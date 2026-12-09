package main

import (
	"io"
	"log"
	"os"

	"golang.org/x/sys/windows/svc"
)

const serviceName = "SolinearNet"

type handler struct{ start func() (func(), error) }

func (h handler) Execute(_ []string, requests <-chan svc.ChangeRequest, status chan<- svc.Status) (bool, uint32) {
	status <- svc.Status{State: svc.StartPending}
	stop, err := h.start()
	if err != nil {
		log.Print(err)
		return true, 1 // the service manager restarts it (failure actions set at registration)
	}
	status <- svc.Status{State: svc.Running, Accepts: svc.AcceptStop | svc.AcceptShutdown}
	for r := range requests {
		switch r.Cmd {
		case svc.Interrogate:
			status <- r.CurrentStatus
		case svc.Stop, svc.Shutdown:
			status <- svc.Status{State: svc.StopPending}
			stop()
			return false, 0
		}
	}
	return false, 0
}

// runService serves the service manager, or from a console runs until stdin closes (for testing without admin).
func runService(start func() (func(), error)) error {
	is, err := svc.IsWindowsService()
	if err != nil {
		return err
	}
	if is {
		return svc.Run(serviceName, handler{start})
	}
	stop, err := start()
	if err != nil {
		return err
	}
	defer stop()
	_, err = io.Copy(io.Discard, os.Stdin)
	return err
}
