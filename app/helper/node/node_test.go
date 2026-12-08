package node

import (
	"context"
	"errors"
	"io"
	"net"
	"net/http"
	"net/http/httptest"
	"net/url"
	"runtime"
	"sync"
	"testing"
	"time"

	"tailscale.com/client/tailscale/apitype"
	"tailscale.com/tailcfg"
)

func TestRequireToken(t *testing.T) {
	h := requireToken("s3cret", http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) { w.WriteHeader(204) }))
	for auth, want := range map[string]int{"": 401, "Bearer nope": 401, "s3cret": 401, "Bearer s3cret": 204} {
		r := httptest.NewRequest("GET", "/status", nil)
		if auth != "" {
			r.Header.Set("Authorization", auth)
		}
		w := httptest.NewRecorder()
		h.ServeHTTP(w, r)
		if w.Code != want {
			t.Errorf("auth %q: got %d want %d", auth, w.Code, want)
		}
	}
}

func TestAgentProxyHeaders(t *testing.T) {
	var got http.Header
	agent := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) { got = r.Header.Clone() }))
	defer agent.Close()
	target, _ := url.Parse(agent.URL)

	for _, login := range []string{"me@x.com", ""} {
		p := httptest.NewServer(agentProxy(target, "sec", func(*http.Request) (string, string) { return login, "dev-" + login }))
		req, _ := http.NewRequest("GET", p.URL+"/info", nil)
		req.Header.Set("X-Solinear-Login", "owner@evil")
		req.Header.Set("x-solinear-secret", "guess")
		req.Header.Set("X-Solinear-Other", "1")
		req.Header.Set("X-Keep", "yes")
		resp, err := http.DefaultClient.Do(req)
		if err != nil {
			t.Fatal(err)
		}
		resp.Body.Close()
		p.Close()
		if got.Get("X-Solinear-Device") != "dev-"+login || got.Get("X-Solinear-Login") != login || got.Get("X-Solinear-Secret") != "sec" ||
			got.Get("X-Solinear-Other") != "" || got.Get("X-Keep") != "yes" {
			t.Errorf("login %q: bad headers %v", login, got)
		}
		if len(got.Values("X-Solinear-Login")) != 1 {
			t.Errorf("duplicate login header: %v", got.Values("X-Solinear-Login"))
		}
	}
}

func udpEcho(t *testing.T, prefix string) (addr string, stop func()) {
	pc, err := net.ListenPacket("udp", "127.0.0.1:0")
	if err != nil {
		t.Fatal(err)
	}
	go func() {
		b := make([]byte, 2048)
		for {
			n, from, err := pc.ReadFrom(b)
			if err != nil {
				return
			}
			pc.WriteTo(append([]byte(prefix), b[:n]...), from)
		}
	}()
	return pc.LocalAddr().String(), func() { pc.Close() }
}

func TestForwardUDP(t *testing.T) {
	backend, stop := udpEcho(t, "echo:")
	defer stop()
	front, _ := net.ListenPacket("udp", "127.0.0.1:0")
	defer front.Close()
	go forwardUDP(front, plainDial, backend, nil, nil, 300*time.Millisecond)

	ask := func(msg string) string {
		c, err := net.Dial("udp", front.LocalAddr().String())
		if err != nil {
			t.Fatal(err)
		}
		defer c.Close()
		c.SetDeadline(time.Now().Add(2 * time.Second))
		c.Write([]byte(msg))
		b := make([]byte, 64)
		n, err := c.Read(b)
		if err != nil {
			t.Fatal(err)
		}
		return string(b[:n])
	}
	// two independent remotes each get their own reply
	if a, b := ask("one"), ask("two"); a != "echo:one" || b != "echo:two" {
		t.Fatalf("got %q %q", a, b)
	}

	// same remote, several packets, one session; then idle expiry and a fresh session works
	c, _ := net.Dial("udp", front.LocalAddr().String())
	defer c.Close()
	c.SetDeadline(time.Now().Add(3 * time.Second))
	b := make([]byte, 64)
	for _, m := range []string{"a", "b"} {
		c.Write([]byte(m))
		n, err := c.Read(b)
		if err != nil || string(b[:n]) != "echo:"+m {
			t.Fatalf("got %q %v", b[:n], err)
		}
	}
	time.Sleep(600 * time.Millisecond)
	c.Write([]byte("c"))
	if n, err := c.Read(b); err != nil || string(b[:n]) != "echo:c" {
		t.Fatalf("after idle: %q %v", b[:n], err)
	}
}

func TestForwardUDPDeniesAndFailedDial(t *testing.T) {
	backend, stop := udpEcho(t, "")
	defer stop()
	front, _ := net.ListenPacket("udp", "127.0.0.1:0")
	defer front.Close()
	go forwardUDP(front, plainDial, backend, func(net.Addr) bool { return false }, nil, time.Second)
	c, _ := net.Dial("udp", front.LocalAddr().String())
	defer c.Close()
	c.SetReadDeadline(time.Now().Add(300 * time.Millisecond))
	c.Write([]byte("x"))
	if _, err := c.Read(make([]byte, 8)); err == nil {
		t.Fatal("denied packet was forwarded")
	}
}

func TestForwardTCP(t *testing.T) {
	back, _ := net.Listen("tcp", "127.0.0.1:0")
	defer back.Close()
	go func() {
		for {
			c, err := back.Accept()
			if err != nil {
				return
			}
			go func() { io.Copy(c, c); c.Close() }()
		}
	}()
	for _, allow := range []bool{true, false} {
		front, _ := net.Listen("tcp", "127.0.0.1:0")
		go forwardTCP(front, func(ctx context.Context, n, a string) (net.Conn, error) { return plainDial(ctx, n, a) },
			back.Addr().String(), func(net.Addr) bool { return allow }, nil)
		c, err := net.Dial("tcp", front.Addr().String())
		if err != nil {
			t.Fatal(err)
		}
		c.SetDeadline(time.Now().Add(time.Second))
		c.Write([]byte("hi"))
		b := make([]byte, 2)
		_, err = io.ReadFull(c, b)
		if allow && (err != nil || string(b) != "hi") {
			t.Fatalf("allowed: %q %v", b, err)
		}
		if !allow && err == nil {
			t.Fatal("denied connection was forwarded")
		}
		c.Close()
		front.Close()
	}
}

func TestGuestPolicy(t *testing.T) {
	now := time.Unix(1000, 0)
	var p policy
	p.set("Owner@x.com", []Guest{
		{Login: "friend@y.com", Admit: 2000},
		{Login: "waiting@y.com"},                        // listed, not admitted: agent only
		{Login: "old@y.com", Expires: 999, Admit: 2000}, // expired
		{Login: "late@y.com", Expires: 1001, Admit: 2000},
	})
	type want struct{ agent, stream bool }
	for login, w := range map[string]want{
		"owner@x.com":    {true, true}, // any case
		"OWNER@x.com":    {true, true},
		"friend@y.com":   {true, true},
		"Friend@Y.com":   {true, true},
		"waiting@y.com":  {true, false},
		"old@y.com":      {false, false},
		"late@y.com":     {true, true},
		"stranger@z.com": {false, false},
		"":               {false, false},
	} {
		if g := p.allowAgent(login, now); g != w.agent {
			t.Errorf("%q agent: got %v", login, g)
		}
		if g := p.allowStream(login, now); g != w.stream {
			t.Errorf("%q stream: got %v", login, g)
		}
	}
	// the admission runs out, and so does the guest
	if p.allowStream("friend@y.com", time.Unix(2000, 0)) || p.allowAgent("late@y.com", time.Unix(1001, 0)) {
		t.Error("expiry not honoured")
	}
	// a new list replaces the old one (Remove)
	p.setGuests(nil)
	if p.allowAgent("friend@y.com", now) || !p.allowAgent("owner@x.com", now) {
		t.Error("remove did not take")
	}
	// no owner set: nobody, not even the empty login
	var q policy
	if q.allowAgent("", now) || q.isOwner("") {
		t.Error("empty owner matched")
	}
}

func TestEventRing(t *testing.T) {
	a := &app{}
	for i := 0; i < 25; i++ {
		a.record("denied", "", "", "100.1.1.1", 1000+i, nil)
	}
	ev := a.eventList()
	if len(ev) != maxEvents || ev[0].Port != 1005 || ev[maxEvents-1].Port != 1024 {
		t.Fatalf("ring: %d events, first %d last %d", len(ev), ev[0].Port, ev[len(ev)-1].Port)
	}
	a.record("denied", "", "", "100.1.1.1", 1024, nil) // same ip/port/kind within 30 s
	a.record("dial_failed", "", "", "100.1.1.1", 1024, errors.New("boom"))
	ev = a.eventList()
	if last := ev[len(ev)-1]; len(ev) != maxEvents || last.Kind != "dial_failed" || last.Error != "boom" {
		t.Fatalf("dedup/kind: %+v", last)
	}
}

func TestForwardTCPEvents(t *testing.T) {
	var kinds []string
	var mu sync.Mutex
	on := func(kind string, _ net.Addr, err error) {
		mu.Lock()
		kinds = append(kinds, kind)
		mu.Unlock()
		if kind == "dial_failed" && err == nil {
			t.Error("dial_failed without error")
		}
	}
	for _, allow := range []bool{false, true} {
		front, _ := net.Listen("tcp", "127.0.0.1:0")
		dead, _ := net.Listen("tcp", "127.0.0.1:0") // nothing listens here once closed
		deadAddr := dead.Addr().String()
		dead.Close()
		go forwardTCP(front, plainDial, deadAddr, func(net.Addr) bool { return allow }, on)
		c, _ := net.Dial("tcp", front.Addr().String())
		c.SetDeadline(time.Now().Add(time.Second))
		c.Read(make([]byte, 1)) // returns when the host closes us
		c.Close()
		front.Close()
	}
	mu.Lock()
	defer mu.Unlock()
	if len(kinds) != 2 || kinds[0] != "denied" || kinds[1] != "dial_failed" {
		t.Fatalf("events: %v", kinds)
	}
}

func TestWhoOfRetries(t *testing.T) {
	calls := 0
	a := &app{whoisCache: map[string]whoisEntry{}, whois: func(context.Context, string) (*apitype.WhoIsResponse, error) {
		if calls++; calls < 3 {
			return nil, errors.New("slow")
		}
		return &apitype.WhoIsResponse{UserProfile: &tailcfg.UserProfile{LoginName: "o@x.com"}}, nil
	}}
	if l, _ := a.whoOf("100.1.1.1:5"); l != "o@x.com" || calls != 3 {
		t.Fatalf("login %q after %d calls", l, calls)
	}
	a.whoisCache = map[string]whoisEntry{}
	a.whois = func(context.Context, string) (*apitype.WhoIsResponse, error) { return nil, errors.New("down") }
	if l, _ := a.whoOf("100.1.1.2"); l != "" || a.eventList()[0].Kind != "whois_failed" {
		t.Fatalf("failure: %q %+v", l, a.eventList())
	}
}

func TestBigBuffers(t *testing.T) {
	bigBuffers(struct{}{}) // no setters: must be a no-op
	c, err := net.ListenPacket("udp", "127.0.0.1:0")
	if err != nil {
		t.Fatal(err)
	}
	defer c.Close()
	bigBuffers(c)
	if runtime.GOOS != "windows" {
		return // Linux doubles/clamps SO_RCVBUF; not panicking is the portable check
	}
	if got, err := rcvbuf(c.(*net.UDPConn)); err != nil || got < 4<<20 {
		t.Errorf("SO_RCVBUF = %d, %v; want >= 4 MiB", got, err)
	}
}