package main

import (
	"bufio"
	"context"
	"crypto/rand"
	"encoding/hex"
	"encoding/json"
	"errors"
	"flag"
	"fmt"
	"net"
	"net/netip"
	"net/url"
	"os"
	"os/signal"
	"path/filepath"
	"strings"
	"sync"
	"syscall"
	"time"

	"tailscale.com/ipn"
	"tailscale.com/ipn/ipnstate"
	"tailscale.com/tsnet"
)

const maxJSON = 64 * 1024

// v1.106.4 removed the legacy initial-netmap subscription. Peer patches also
// include peer additions/removals, so all membership changes trigger a refresh.
const peerWatchOptions = ipn.NotifyInitialState | ipn.NotifyInitialStatus | ipn.NotifyPeerPatches | ipn.NotifyPeerWireGuardState

type request struct {
	Type       string  `json:"type"`
	RoomID     string  `json:"room_id,omitempty"`
	RoomName   string  `json:"room_name,omitempty"`
	ControlURL *string `json:"control_url,omitempty"`
	Token      string  `json:"token,omitempty"`
	LocalPort  uint16  `json:"local_port,omitempty"`
}
type response struct {
	Type          string   `json:"type"`
	Message       string   `json:"message,omitempty"`
	PeerID        string   `json:"peer_id,omitempty"`
	VirtualAddr   string   `json:"virtual_addr,omitempty"`
	ListenURLs    []string `json:"listen_urls,omitempty"`
	DatagramToken string   `json:"datagram_token,omitempty"`
	Peers         []peer   `json:"peers"`
}
type peer struct {
	PeerID      string  `json:"peer_id"`
	VirtualAddr string  `json:"virtual_addr"`
	IsDirect    bool    `json:"is_direct_p2p"`
	RTT         float32 `json:"rtt_ms"`
	Cost        int     `json:"route_cost"`
	NextHop     *string `json:"next_hop_peer_id"`
}

type roomSession struct {
	server    *tsnet.Server
	prefix    string
	token     string
	localIP   netip.Addr
	peerID    string
	cancel    context.CancelFunc
	mu        sync.RWMutex
	peers     []peer
	sockets   map[net.Conn]net.PacketConn
	closed    bool
	closeOnce sync.Once
}

func (s *roomSession) close() {
	// Concurrent control teardown and process shutdown must both wait for the
	// actual server Close: the state directory cannot be reused before it ends.
	s.closeOnce.Do(func() {
		s.cancel()
		s.mu.Lock()
		s.closed = true
		for tcp, udp := range s.sockets {
			tcp.Close()
			udp.Close()
		}
		s.mu.Unlock()
		s.server.Close()
	})
}
func preferredIP(ips []netip.Addr) (netip.Addr, bool) {
	for _, ip := range ips {
		if ip.Is6() && !ip.IsUnspecified() && !ip.IsMulticast() {
			return ip, true
		}
	}
	for _, ip := range ips {
		if ip.Is4() && !ip.IsUnspecified() && !ip.IsMulticast() {
			return ip, true
		}
	}
	return netip.Addr{}, false
}
func peersFromStatus(status *ipnstate.Status, prefix, localID string) []peer {
	peers := make([]peer, 0)
	if status == nil || status.BackendState != "Running" {
		return peers
	}
	for _, p := range status.Peer {
		if p == nil || !p.Online || string(p.ID) == "" || string(p.ID) == localID || !strings.HasPrefix(p.HostName, prefix) {
			continue
		}
		ip, ok := preferredIP(p.TailscaleIPs)
		if !ok {
			continue
		}
		direct := p.CurAddr != ""
		cost := 2
		if direct {
			cost = 1
		}
		peers = append(peers, peer{PeerID: "tsnet-" + string(p.ID), VirtualAddr: netip.AddrPortFrom(ip, 19443).String(), IsDirect: direct, Cost: cost})
		if len(peers) == 256 {
			break
		}
	}
	return peers
}
func (s *roomSession) refresh(ctx context.Context) {
	peers := make([]peer, 0)
	client, err := s.server.LocalClient()
	if err == nil {
		query, cancel := context.WithTimeout(ctx, 2*time.Second)
		defer cancel()
		if status, err := client.Status(query); err == nil {
			peers = peersFromStatus(status, s.prefix, strings.TrimPrefix(s.peerID, "tsnet-"))
		}
	}
	s.mu.Lock()
	if !s.closed {
		s.peers = peers
	}
	s.mu.Unlock()
}
func (s *roomSession) watch(ctx context.Context) {
	client, err := s.server.LocalClient()
	// Subscribe to real backend/netmap changes; a timer also refreshes measured
	// transport route state, which does not always issue a netmap notification.
	changes := make(chan struct{}, 1)
	if err == nil {
		if watcher, err := client.WatchIPNBus(ctx, peerWatchOptions); err == nil {
			defer watcher.Close()
			go func() {
				for {
					if _, err := watcher.Next(); err != nil {
						return
					}
					select {
					case changes <- struct{}{}:
					default:
					}
				}
			}()
		}
	}
	tick := time.NewTicker(2 * time.Second)
	defer tick.Stop()
	for {
		select {
		case <-ctx.Done():
			return
		case <-changes:
			s.refresh(ctx)
		case <-tick.C:
			s.refresh(ctx)
		}
	}
}
func validRoomID(id string) bool {
	b, e := hex.DecodeString(id)
	return e == nil && len(b) == 16 && id == strings.ToLower(id)
}
func validateControlURL(raw string) bool {
	u, err := url.Parse(raw)
	return err == nil && (u.Scheme == "https" || u.Scheme == "http") && u.Hostname() != "" && u.User == nil && u.RawQuery == "" && u.Fragment == ""
}

type service struct {
	stateDir, hostname, controlURL string
	mu                             sync.Mutex
	rooms                          map[string]*roomSession
	pending                        map[string]bool
}

func (v *service) connect(ctx context.Context, r request) (*roomSession, error) {
	if !validRoomID(r.RoomID) {
		return nil, errors.New("invalid lowercase 128-bit room_id")
	}
	control := v.controlURL
	if r.ControlURL != nil {
		control = *r.ControlURL
	}
	if control != "" && !validateControlURL(control) {
		return nil, errors.New("control URL requires HTTP(S) without credentials/query/fragment")
	}
	v.mu.Lock()
	if v.pending[r.RoomID] {
		v.mu.Unlock()
		return nil, errors.New("this room already has a local sidecar session")
	}
	if len(v.pending) >= 8 {
		v.mu.Unlock()
		return nil, errors.New("sidecar has reached its 8-room limit")
	}
	v.pending[r.RoomID] = true
	v.mu.Unlock()
	success := false
	defer func() {
		if !success {
			v.mu.Lock()
			delete(v.pending, r.RoomID)
			v.mu.Unlock()
		}
	}()
	token := make([]byte, 32)
	if _, err := rand.Read(token); err != nil {
		return nil, errors.New("could not create local bridge capability")
	}
	// Official tsnet.Server owns a userspace stack; no host TUN or route changes.
	// Suppress backend/user logging: auth keys and login URLs must not enter logs.
	quiet := func(string, ...any) {}
	prefix := "lv-" + r.RoomID + "-"
	srv := &tsnet.Server{Dir: filepath.Join(v.stateDir, r.RoomID), Hostname: prefix + v.hostname, ControlURL: control, AuthKey: os.Getenv("TS_AUTHKEY"), Logf: quiet, UserLogf: quiet}
	startup, cancelStartup := context.WithTimeout(ctx, 30*time.Second)
	status, err := srv.Up(startup)
	cancelStartup()
	if err != nil {
		srv.Close()
		// Generic adapter errors enter the engine's persistent log. Never return
		// backend errors or AuthURL here: either can contain credential material.
		return nil, errors.New("tsnet did not become Running within 30s; explicitly set TS_AUTHKEY or approve this node in your control server, then retry")
	}
	ip, ok := preferredIP(status.TailscaleIPs)
	if status.BackendState != "Running" || status.Self == nil || string(status.Self.ID) == "" || !ok {
		srv.Close()
		return nil, errors.New("tsnet is not Running with a valid node identity and Tailnet address")
	}
	lifetime, cancel := context.WithCancel(context.Background())
	s := &roomSession{server: srv, prefix: prefix, token: hex.EncodeToString(token), localIP: ip, peerID: "tsnet-" + string(status.Self.ID), cancel: cancel, sockets: make(map[net.Conn]net.PacketConn)}
	s.peers = peersFromStatus(status, prefix, string(status.Self.ID))
	v.mu.Lock()
	v.rooms[s.token] = s
	v.mu.Unlock()
	go s.watch(lifetime)
	success = true
	return s, nil
}
func (v *service) remove(id string, s *roomSession) {
	// Keep the room reserved while its tsnet node releases the state directory.
	// Never hold the registry mutex while waiting for network/server shutdown.
	s.close()
	v.mu.Lock()
	delete(v.rooms, s.token)
	delete(v.pending, id)
	v.mu.Unlock()
}
func readRequest(reader *bufio.Reader) (request, error) {
	var r request
	data, err := reader.ReadSlice('\n')
	if err != nil {
		return r, err
	}
	if len(data) > maxJSON {
		return r, errors.New("JSON frame exceeds 64KiB")
	}
	err = json.Unmarshal(data, &r)
	return r, err
}
func respond(conn net.Conn, r response) error {
	conn.SetWriteDeadline(time.Now().Add(5 * time.Second))
	err := json.NewEncoder(conn).Encode(r)
	conn.SetWriteDeadline(time.Time{})
	return err
}
func fail(conn net.Conn, message string) {
	_ = respond(conn, response{Type: "error", Message: message})
}
func (v *service) handle(ctx context.Context, conn net.Conn) {
	defer conn.Close()
	conn.SetReadDeadline(time.Now().Add(5 * time.Second))
	reader := bufio.NewReaderSize(conn, maxJSON)
	first, err := readRequest(reader)
	if err != nil {
		fail(conn, "invalid initial bounded JSON request")
		return
	}
	conn.SetReadDeadline(time.Time{})
	if first.Type == "bind_datagram" {
		v.bridge(conn, reader, first)
		return
	}
	if first.Type != "connect" {
		fail(conn, "first request must be connect or bind_datagram")
		return
	}
	// Detect an aborted Rust handshake while tsnet.Up is waiting for login.
	// Queue at most one request; the protocol requires request/response ordering.
	sessionCtx, cancel := context.WithCancel(ctx)
	defer cancel()
	requests := make(chan request, 1)
	go func() {
		defer close(requests)
		for {
			r, e := readRequest(reader)
			if e != nil {
				cancel()
				return
			}
			select {
			case requests <- r:
			case <-sessionCtx.Done():
				return
			}
		}
	}()
	s, err := v.connect(sessionCtx, first)
	if err != nil {
		fail(conn, err.Error())
		return
	}
	defer v.remove(first.RoomID, s)
	if respond(conn, response{Type: "connected", PeerID: s.peerID, VirtualAddr: netip.AddrPortFrom(s.localIP, 19443).String(), ListenURLs: []string{"tsnet://" + netip.AddrPortFrom(s.localIP, 19443).String()}, DatagramToken: s.token}) != nil {
		return
	}
	for {
		select {
		case <-sessionCtx.Done():
			return
		case r, ok := <-requests:
			if !ok {
				return
			}
			switch r.Type {
			case "peers":
				s.mu.RLock()
				peers := append([]peer{}, s.peers...)
				s.mu.RUnlock()
				if respond(conn, response{Type: "peer_list", Peers: peers}) != nil {
					return
				}
			case "disconnect":
				_ = respond(conn, response{Type: "disconnected"})
				return
			default:
				fail(conn, "unsupported control request")
				return
			}
		}
	}
}
func main() {
	defaultDir, _ := os.UserConfigDir()
	ipc := flag.String("ipc", "127.0.0.1:19444", "Numeric loopback TCP IPC address")
	state := flag.String("state-dir", filepath.Join(defaultDir, "LanVox", "tsnet"), "Private per-room tsnet state directory")
	host, _ := os.Hostname()
	hostname := flag.String("hostname", host, "Tailnet hostname suffix (20 characters maximum)")
	control := flag.String("control-url", os.Getenv("LANVOX_TSNET_CONTROL_URL"), "Optional Headscale/Tailscale control URL (no credentials)")
	flag.Parse()
	address, err := netip.ParseAddrPort(*ipc)
	if err != nil || !address.Addr().IsLoopback() || address.Port() == 0 {
		fmt.Fprintln(os.Stderr, "IPC must be a numeric loopback address with a nonzero port")
		os.Exit(1)
	}
	suffix := strings.Map(func(r rune) rune {
		if r >= 'a' && r <= 'z' || r >= 'A' && r <= 'Z' || r >= '0' && r <= '9' || r == '-' {
			return r
		}
		return '-'
	}, *hostname)
	suffix = strings.Trim(suffix, "-")
	if suffix == "" {
		suffix = "node"
	}
	if len(suffix) > 20 {
		suffix = suffix[:20]
	}
	listener, err := net.Listen("tcp", *ipc)
	if err != nil {
		fmt.Fprintln(os.Stderr, "could not bind loopback IPC listener")
		os.Exit(1)
	}
	ctx, cancel := signal.NotifyContext(context.Background(), os.Interrupt, syscall.SIGTERM)
	defer cancel()
	svc := &service{stateDir: *state, hostname: suffix, controlURL: *control, rooms: make(map[string]*roomSession), pending: make(map[string]bool)}
	go func() {
		<-ctx.Done()
		listener.Close()
		svc.mu.Lock()
		rooms := make([]*roomSession, 0, len(svc.rooms))
		for _, s := range svc.rooms {
			rooms = append(rooms, s)
		}
		svc.mu.Unlock()
		for _, s := range rooms {
			s.close()
		}
	}()
	fmt.Fprintf(os.Stderr, "LanVox tsnet helper listening on %s (userspace, no TUN)\n", listener.Addr())
	slots := make(chan struct{}, 32)
	for {
		conn, err := listener.Accept()
		if err != nil {
			if ctx.Err() != nil {
				return
			}
			continue
		}
		select {
		case slots <- struct{}{}:
			go func() { defer func() { <-slots }(); svc.handle(ctx, conn) }()
		default:
			conn.Close()
		}
	}
}
