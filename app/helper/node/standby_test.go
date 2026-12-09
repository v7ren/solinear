package node

import (
	"context"
	"net/http"
	"net/http/httptest"
	"strings"
	"testing"
	"time"

	"tailscale.com/client/tailscale/apitype"
	"tailscale.com/tailcfg"
)

// serviceApp is an app in service mode whose callers all have the login in *who.
func serviceApp(t *testing.T, who *string) *app {
	a := &app{persist: t.TempDir(), whoisCache: map[string]whoisEntry{}}
	a.whois = func(context.Context, string) (*apitype.WhoIsResponse, error) {
		return &apitype.WhoIsResponse{UserProfile: &tailcfg.UserProfile{LoginName: *who}}, nil
	}
	a.pol.set("me@x.com", nil)
	return a
}

func call(a *app, method, path string) (int, string) {
	w := httptest.NewRecorder()
	a.serveAgent(w, httptest.NewRequest(method, path, nil))
	return w.Code, w.Body.String()
}

func TestStandbyAnswersOnlyWhatAStreamNeeds(t *testing.T) {
	who := "me@x.com"
	a := serviceApp(t, &who)
	if err := a.save(saved{"me@x.com", map[string]any{"name": "pc", "solinear": 1}}); err != nil {
		t.Fatal(err)
	}
	if code, body := call(a, "GET", "/info"); code != 200 || !strings.Contains(body, `"name":"pc"`) || !strings.Contains(body, `"standby":true`) {
		t.Fatal(code, body)
	}
	for _, p := range []string{"/keys", "/session", "/cancel"} {
		if code, _ := call(a, "POST", p); code != 200 {
			t.Fatal(p, code)
		}
	}
	for _, p := range []string{"/pair", "/action", "/input", "/ai/run", "/clip/get", "/file/put"} {
		if code, _ := call(a, "POST", p); code != 503 {
			t.Fatal(p, code)
		}
	}
	who = "guest@y.com"
	a.whoisCache = map[string]whoisEntry{}
	a.pol.setGuests([]Guest{{Login: who}})
	if code, _ := call(a, "GET", "/info"); code != 403 {
		t.Fatal("guest in standby", code)
	}
}

func TestAppGetsRequestsOnlyWhileAttached(t *testing.T) {
	who := "me@x.com"
	a := serviceApp(t, &who)
	a.setProxy(http.HandlerFunc(func(w http.ResponseWriter, _ *http.Request) { w.WriteHeader(299) }))
	if code, _ := call(a, "POST", "/pair"); code != 503 {
		t.Fatal("proxy used without a lease", code)
	}
	srv := httptest.NewServer(http.HandlerFunc(a.attach))
	defer srv.Close()
	ctx, quit := context.WithCancel(context.Background())
	req, _ := http.NewRequestWithContext(ctx, "GET", srv.URL, nil)
	res, err := http.DefaultClient.Do(req) // returns once the lease is counted
	if err != nil {
		t.Fatal(err)
	}
	defer res.Body.Close()
	if code, _ := call(a, "POST", "/pair"); code != 299 {
		t.Fatal("attached app not reached", code)
	}
	quit() // the app dies
	for end := time.Now().Add(5 * time.Second); ; time.Sleep(10 * time.Millisecond) {
		if code, _ := call(a, "POST", "/pair"); code == 503 {
			break
		}
		if time.Now().After(end) {
			t.Fatal("lease never released")
		}
	}
}

func TestHostingOffIsForgotten(t *testing.T) {
	who := "me@x.com"
	a := serviceApp(t, &who)
	if !a.restore() { // nothing saved: nothing to do
		t.Fatal("restore wants to retry with no host.json")
	}
	if err := a.save(saved{Owner: "me@x.com"}); err != nil {
		t.Fatal(err)
	}
	if err := a.setHost(false, "", "", ""); err != nil {
		t.Fatal(err)
	}
	if _, ok := a.loadSaved(); ok {
		t.Fatal("host.json survived turning hosting off")
	}
}

type closed bool

func (c *closed) Close() error { *c = true; return nil }

func TestBadHostRequestStillEndsOldHosting(t *testing.T) {
	who := "me@x.com"
	a := serviceApp(t, &who)
	var old closed
	a.host = &group{}
	a.host.add(&old)
	if a.setHost(true, "", "", "") == nil || !bool(old) || a.host != nil {
		t.Fatal("old host still open", old, a.host)
	}
}
