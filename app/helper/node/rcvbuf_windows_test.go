package node

import (
	"net"
	"syscall"
)

func rcvbuf(c *net.UDPConn) (n int, err error) {
	rc, err := c.SyscallConn()
	if err != nil {
		return
	}
	rc.Control(func(fd uintptr) { n, err = syscall.GetsockoptInt(syscall.Handle(fd), syscall.SOL_SOCKET, syscall.SO_RCVBUF) })
	return
}
