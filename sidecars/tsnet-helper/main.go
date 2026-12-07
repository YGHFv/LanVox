package main

import (
	"flag"
	"fmt"
	"os"
	"os/signal"
	"syscall"
)

func main() {
	ipcAddr := flag.String("ipc", "127.0.0.1:19501", "Local IPC/UDP bridge address for LanVox Rust core")
	hostname := flag.String("hostname", "lanvox-node", "Tailscale node hostname inside tailnet")
	flag.Parse()

	fmt.Printf("[tsnet-helper] starting userspace Tailscale sidecar (hostname=%s, ipc=%s)\n", *hostname, *ipcAddr)
	fmt.Println("[tsnet-helper] Phase 3 TODO: initialize tailscale.com/tsnet.Server and bridge UDP datagrams")

	sigCh := make(chan os.Signal, 1)
	signal.Notify(sigCh, syscall.SIGINT, syscall.SIGTERM)
	<-sigCh
	fmt.Println("[tsnet-helper] shutdown cleanly")
}
