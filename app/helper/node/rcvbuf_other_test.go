//go:build !windows

package node

import "net"

func rcvbuf(*net.UDPConn) (int, error) { return 0, nil }
