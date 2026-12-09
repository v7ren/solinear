package main

import (
	"os"
	"path/filepath"
	"testing"
)

func TestServiceLogStaysSmall(t *testing.T) {
	f, err := os.Create(filepath.Join(t.TempDir(), "net.log"))
	if err != nil {
		t.Fatal(err)
	}
	defer f.Close()
	c := &cappedLog{f: f, max: 10}
	for _, s := range []string{"123456", "789", "abcd"} {
		if _, err := c.Write([]byte(s)); err != nil {
			t.Fatal(err)
		}
	}
	if b, _ := os.ReadFile(f.Name()); string(b) != "abcd" {
		t.Fatalf("%q", b)
	}
}
