// `solinear-net --service <dir>`: the node as a Windows service (docs/plan-always-reachable.md). <dir>\state holds
// the tailnet identity; <dir>\attach\attach.json tells the app where the control API is. The folder's access list
// is set by `solinear always-reachable on`, not here.
package main

import (
	"crypto/rand"
	"encoding/hex"
	"encoding/json"
	"errors"
	"io/fs"
	"log"
	"os"
	"path/filepath"

	"solinear-net/node"
)

// cappedLog starts the file over when it is full: tsnet is chatty and a service runs for months.
// The log package serialises writes.
type cappedLog struct {
	f      *os.File
	n, max int
}

func (c *cappedLog) Write(p []byte) (int, error) {
	if c.n+len(p) > c.max {
		if err := c.f.Truncate(0); err != nil {
			return 0, err
		}
		if _, err := c.f.Seek(0, 0); err != nil {
			return 0, err
		}
		c.n = 0
	}
	n, err := c.f.Write(p)
	c.n += n
	return n, err
}

// startService brings the node up under dir and returns how to stop it.
func startService(dir, hostname, loginServer string) (func(), error) {
	state, attach := filepath.Join(dir, "state"), filepath.Join(dir, "attach")
	for _, d := range []string{state, attach} {
		if err := os.MkdirAll(d, 0o700); err != nil {
			return nil, err
		}
	}
	// a crash leaves the last port and token behind: gone before anything can read them as current
	file := filepath.Join(attach, "attach.json")
	if err := os.Remove(file); err != nil && !errors.Is(err, fs.ErrNotExist) {
		return nil, err
	}
	if f, err := os.Create(filepath.Join(state, "net.log")); err == nil {
		log.SetOutput(&cappedLog{f: f, max: 4 << 20})
	}
	b := make([]byte, 32)
	if _, err := rand.Read(b); err != nil {
		return nil, err
	}
	token := hex.EncodeToString(b)
	n, err := node.Start(node.Options{State: state, Hostname: hostname, Control: "127.0.0.1:0", Token: token,
		LoginServer: loginServer, Logf: log.Printf, Persist: true})
	if err != nil {
		return nil, err
	}
	if err := writeAttach(file, n.Addr.String(), token); err != nil {
		n.Close()
		return nil, err
	}
	return func() { os.Remove(file); n.Close() }, nil
}

func writeAttach(file, control, token string) error {
	b, err := json.Marshal(map[string]string{"control": control, "token": token})
	if err != nil {
		return err
	}
	tmp := file + ".tmp"
	if err := os.WriteFile(tmp, b, 0o600); err != nil {
		return err
	}
	return os.Rename(tmp, file)
}
