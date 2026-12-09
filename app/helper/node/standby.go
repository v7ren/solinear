// Service mode (docs/plan-always-reachable.md): the node outlives the app. The app holds GET /attach open; while it
// does, agent requests go to the app, otherwise the small standby agent here answers.
package node

import (
	"encoding/json"
	"net"
	"net/http"
	"os"
	"path/filepath"
	"strconv"
	"time"
)

// saved is what the service needs to host again after a restart, in <state>/host.json.
type saved struct {
	Owner string         `json:"owner"`
	Info  map[string]any `json:"info"` // the app's last /info body
}

func (a *app) savedPath() string { return filepath.Join(a.persist, "host.json") }

func (a *app) loadSaved() (s saved, ok bool) {
	b, err := os.ReadFile(a.savedPath())
	return s, err == nil && json.Unmarshal(b, &s) == nil && s.Owner != ""
}

func (a *app) save(s saved) error {
	b, err := json.Marshal(s)
	if err != nil {
		return err
	}
	tmp := a.savedPath() + ".tmp"
	if err := os.WriteFile(tmp, b, 0o600); err != nil {
		return err
	}
	return os.Rename(tmp, a.savedPath())
}

func (a *app) setProxy(h http.Handler) {
	a.pmu.Lock()
	a.proxy = h
	a.pmu.Unlock()
}

// serveAgent sends a tailnet agent request to the app, or to the standby agent when no app is there. A process that
// grabs the app's loopback port after it left must never get requests: hence the lease, not "try and see".
func (a *app) serveAgent(w http.ResponseWriter, r *http.Request) {
	a.pmu.Lock()
	proxy, live := a.proxy, a.persist == "" || a.leases > 0
	a.pmu.Unlock()
	if proxy != nil && live {
		proxy.ServeHTTP(w, r)
		return
	}
	a.standby(w, r)
}

// standby does only what a client needs to start a stream with an already paired device. Owner only.
func (a *app) standby(w http.ResponseWriter, r *http.Request) {
	if !a.pol.isOwner(a.loginOf(r.RemoteAddr)) {
		writeJSON(w, 403, map[string]any{"error": "Guests can connect once someone is signed in on this computer."})
		return
	}
	switch r.Method + " " + r.URL.Path {
	case "GET /info":
		s, _ := a.loadSaved()
		info := s.Info
		if info == nil {
			info = map[string]any{"solinear": 1, "os": "windows"}
		}
		info["standby"], info["stream"] = true, 0
		if c, err := net.DialTimeout("tcp", "127.0.0.1:"+strconv.Itoa(streamPort), 300*time.Millisecond); err == nil {
			c.Close()
			info["stream"] = 1
		}
		writeJSON(w, 200, info)
	case "POST /keys":
		writeJSON(w, 200, map[string]any{"status": true, "restarted": false})
	case "POST /session", "POST /cancel":
		writeJSON(w, 200, map[string]any{"status": true})
	default:
		writeJSON(w, 503, map[string]any{"error": "Nobody is signed in on this computer yet."})
	}
}

// attach is the app's lease: it lasts as long as the request does.
func (a *app) attach(w http.ResponseWriter, r *http.Request) {
	a.pmu.Lock()
	a.leases++
	a.pmu.Unlock()
	defer a.release()
	w.WriteHeader(200)
	if f, ok := w.(http.Flusher); ok {
		f.Flush()
	}
	<-r.Context().Done()
}

func (a *app) release() {
	a.pmu.Lock()
	a.leases--
	last := a.leases == 0
	if last {
		a.proxy = nil
	}
	a.pmu.Unlock()
	if last { // what only the app can vouch for ends with it
		a.pol.setGuests(nil)
		a.disconnect()
	}
}

// restore opens the host ports from host.json after a restart. True when there is nothing left to do.
func (a *app) restore() bool {
	a.mu.Lock()
	defer a.mu.Unlock()
	s, ok := a.loadSaved()
	if a.host != nil || !ok {
		return true
	}
	return a.listen(s.Owner) == nil // fails until the node is on the tailnet
}
