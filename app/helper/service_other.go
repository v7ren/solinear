//go:build !windows

package main

import "errors"

func runService(func() (func(), error)) error { return errors.New("--service is Windows only") }
