package main

import (
	"bufio"
	"bytes"
	"context"
	"encoding/binary"
	"io"
	"net"
	"net/netip"
	"strings"
	"sync/atomic"
	"testing"
	"time"

	"tailscale.com/ipn"
	"tailscale.com/ipn/ipnstate"
	"tailscale.com/types/key"
)

func TestPeerWatchOptionsMatchPinnedTailscale(t *testing.T) {
	if err := ipn.ValidateNotifyWatchOpt(peerWatchOptions); err != nil {
		t.Fatal(err)
	}
	if peerWatchOptions&ipn.NotifyPeerPatches == 0 || peerWatchOptions&ipn.NotifyInitialStatus == 0 {
		t.Fatal("missing initial status or peer membership updates")
	}
}

func TestRoomAllowlistTracksNodeAddressAndRemoval(t *testing.T) {
	oldAddress := netip.MustParseAddrPort("[fd7a:115c:a1e0::2]:19443")
	newAddress := netip.MustParseAddrPort("[fd7a:115c:a1e0::3]:19443")
	s := &roomSession{peers: []peer{{PeerID: "tsnet-node", VirtualAddr: oldAddress.String()}}}
	if !s.allows(oldAddress) || !s.allows(netip.AddrPortFrom(oldAddress.Addr(), 49152)) || s.allows(newAddress) || s.allows(netip.AddrPortFrom(oldAddress.Addr(), 0)) {
		t.Fatal("allowlist must allow current room node IP with a nonzero media port only")
	}
	s.mu.Lock()
	s.peers = []peer{{PeerID: "tsnet-node", VirtualAddr: newAddress.String()}}
	s.mu.Unlock()
	if s.allows(oldAddress) || !s.allows(newAddress) {
		t.Fatal("node address change retained the previous endpoint")
	}
	s.mu.Lock()
	s.peers = nil
	s.mu.Unlock()
	if s.allows(newAddress) {
		t.Fatal("removed/offline node remained allowed")
	}
	s.mu.Lock()
	s.peers = []peer{{VirtualAddr: newAddress.String()}}
	s.closed = true
	s.mu.Unlock()
	if s.allows(newAddress) {
		t.Fatal("closed room remained allowed")
	}
}

func TestBinaryDatagramRoundTripAndBounds(t *testing.T) {
	for _, literal := range []string{"100.64.1.2:19443", "[fd7a:115c:a1e0::42]:19444"} {
		address := netip.MustParseAddrPort(literal)
		payload := []byte{0, 1, 10, 255}
		body, err := encodeDatagram(address, payload)
		if err != nil {
			t.Fatal(err)
		}
		var wire bytes.Buffer
		if err = writeBinary(&wire, body); err != nil {
			t.Fatal(err)
		}
		frame, err := readBinary(&wire)
		if err != nil {
			t.Fatal(err)
		}
		got, data, err := decodeDatagram(frame)
		if err != nil || got != address || !bytes.Equal(data, payload) {
			t.Fatal(got, data, err)
		}
	}
	for _, bad := range []string{"0.0.0.0:1", "[::]:1", "[ff02::1]:1", "100.64.1.2:0", "[fe80::1%12]:1"} {
		if _, err := encodeDatagram(netip.MustParseAddrPort(bad), nil); err == nil {
			t.Fatal("accepted", bad)
		}
	}
	if _, err := encodeDatagram(netip.MustParseAddrPort("100.64.1.2:1"), make([]byte, maxDatagram+1)); err == nil {
		t.Fatal("oversized payload")
	}
	for _, size := range []uint32{0, 7, maxBinaryFrame + 1, ^uint32(0)} {
		var h [4]byte
		binary.BigEndian.PutUint32(h[:], size)
		if _, err := readBinary(bytes.NewReader(h[:])); err == nil {
			t.Fatal("accepted length", size)
		}
	}
	for _, body := range [][]byte{{}, {1, 6, 0, 1, 1, 2, 3, 4}, {2, 4, 0, 1, 1, 2, 3, 4}, {1, 8, 0, 1, 1, 2, 3, 4}, {1, 4, 0, 0, 1, 2, 3, 4}} {
		if _, _, err := decodeDatagram(body); err == nil {
			t.Fatal("accepted invalid body")
		}
	}
}
func TestBoundedJSONAndConfiguration(t *testing.T) {
	if !validRoomID(strings.Repeat("ab", 16)) || validRoomID(strings.Repeat("AB", 16)) || validRoomID("../state") {
		t.Fatal("room identity validation")
	}
	for _, raw := range []string{"https://control.example", "http://127.0.0.1:8080"} {
		if !validateControlURL(raw) {
			t.Fatal(raw)
		}
	}
	for _, raw := range []string{"https://key@control.example", "https://control.example/?key=secret", "file:///tmp/control", "garbage"} {
		if validateControlURL(raw) {
			t.Fatal(raw)
		}
	}
	if _, err := readRequest(bufio.NewReaderSize(strings.NewReader(strings.Repeat("x", maxJSON+1)+"\n"), maxJSON)); err == nil {
		t.Fatal("unbounded JSON")
	}
	svc := &service{rooms: make(map[string]*roomSession), pending: make(map[string]bool)}
	if _, err := svc.connect(context.Background(), request{RoomID: "../escape"}); err == nil {
		t.Fatal("unsafe state path")
	}
}
func TestPeerSnapshotUsesRealOnlineRoomNodes(t *testing.T) {
	prefix := "lv-" + strings.Repeat("a", 32) + "-"
	status := &ipnstate.Status{BackendState: "Running", Peer: map[key.NodePublic]*ipnstate.PeerStatus{}}
	status.Peer[key.NodePublic{}] = &ipnstate.PeerStatus{ID: "remote", Online: true, HostName: prefix + "pc", TailscaleIPs: []netip.Addr{netip.MustParseAddr("100.64.1.2"), netip.MustParseAddr("fd7a:115c:a1e0::2")}, CurAddr: "[240e::1]:1234"}
	peers := peersFromStatus(status, prefix, "local")
	if len(peers) != 1 || peers[0].PeerID != "tsnet-remote" || peers[0].VirtualAddr != "[fd7a:115c:a1e0::2]:19443" || !peers[0].IsDirect {
		t.Fatal(peers)
	}
	status.Peer[key.NodePublic{}].Online = false
	if len(peersFromStatus(status, prefix, "local")) != 0 {
		t.Fatal("offline peer")
	}
	status.Peer[key.NodePublic{}].Online = true
	status.Peer[key.NodePublic{}].HostName = "unrelated-node"
	if len(peersFromStatus(status, prefix, "local")) != 0 {
		t.Fatal("unrelated tailnet node")
	}
	status.BackendState = "NeedsLogin"
	if len(peersFromStatus(status, prefix, "local")) != 0 {
		t.Fatal("not running")
	}
}
func TestBinaryBridgePreservesDatagramsBothWaysAndCloses(t *testing.T) {
	udp, err := net.ListenPacket("udp4", "127.0.0.1:0")
	if err != nil {
		t.Fatal(err)
	}
	defer udp.Close()
	remote, err := net.ListenPacket("udp4", "127.0.0.1:0")
	if err != nil {
		t.Fatal(err)
	}
	defer remote.Close()
	host, client := net.Pipe()
	defer client.Close()
	done := make(chan struct{})
	go func() { pumpDatagrams(host, host, udp, func(netip.AddrPort) bool { return true }); close(done) }()
	client.SetDeadline(time.Now().Add(3 * time.Second))
	remote.SetDeadline(time.Now().Add(3 * time.Second))
	destination := netip.MustParseAddrPort(remote.LocalAddr().String())
	body, _ := encodeDatagram(destination, []byte("outgoing"))
	if err := writeBinary(client, body); err != nil {
		t.Fatal(err)
	}
	buffer := make([]byte, 64)
	n, from, err := remote.ReadFrom(buffer)
	if err != nil || string(buffer[:n]) != "outgoing" {
		t.Fatal(n, err)
	}
	if _, err := remote.WriteTo([]byte("incoming"), from); err != nil {
		t.Fatal(err)
	}
	body, err = readBinary(client)
	if err != nil {
		t.Fatal(err)
	}
	address, payload, err := decodeDatagram(body)
	if err != nil || address != destination || string(payload) != "incoming" {
		t.Fatal(address, string(payload), err)
	}
	client.Close()
	select {
	case <-done:
	case <-time.After(3 * time.Second):
		t.Fatal("bridge did not close")
	}
}

func TestUnallowedDestinationDoesNotCloseOtherPeerFlows(t *testing.T) {
	udp, err := net.ListenPacket("udp4", "127.0.0.1:0")
	if err != nil {
		t.Fatal(err)
	}
	defer udp.Close()
	remote, err := net.ListenPacket("udp4", "127.0.0.1:0")
	if err != nil {
		t.Fatal(err)
	}
	defer remote.Close()
	host, client := net.Pipe()
	defer client.Close()
	destination := netip.MustParseAddrPort(remote.LocalAddr().String())
	removed := netip.MustParseAddrPort("127.0.0.2:19443")
	var oldAllowed atomic.Bool
	oldAllowed.Store(true)
	done := make(chan struct{})
	go func() {
		pumpDatagrams(host, host, udp, func(address netip.AddrPort) bool {
			return address == destination || (oldAllowed.Load() && address == removed)
		})
		close(done)
	}()
	client.SetDeadline(time.Now().Add(3 * time.Second))
	remote.SetDeadline(time.Now().Add(3 * time.Second))
	// Simulate a snapshot removing the old node while packets are queued.
	oldAllowed.Store(false)
	for _, address := range []netip.AddrPort{netip.MustParseAddrPort("127.0.0.3:19443"), removed, destination} {
		body, err := encodeDatagram(address, []byte("valid flow survives"))
		if err != nil {
			t.Fatal(err)
		}
		if err := writeBinary(client, body); err != nil {
			t.Fatal(err)
		}
	}
	buffer := make([]byte, 64)
	n, from, err := remote.ReadFrom(buffer)
	if err != nil || string(buffer[:n]) != "valid flow survives" {
		t.Fatal(n, err)
	}
	if _, err := remote.WriteTo([]byte("valid reply"), from); err != nil {
		t.Fatal(err)
	}
	body, err := readBinary(client)
	if err != nil {
		t.Fatal(err)
	}
	address, payload, err := decodeDatagram(body)
	if err != nil || address != destination || string(payload) != "valid reply" {
		t.Fatal(address, string(payload), err)
	}
	client.Close()
	select {
	case <-done:
	case <-time.After(3 * time.Second):
		t.Fatal("bridge did not close")
	}
}
func TestExpiredBridgeTokenRejected(t *testing.T) {
	svc := &service{rooms: make(map[string]*roomSession)}
	host, client := net.Pipe()
	defer client.Close()
	go func() {
		defer host.Close()
		svc.bridge(host, bufio.NewReader(host), request{Token: strings.Repeat("a", 64)})
	}()
	client.SetDeadline(time.Now().Add(time.Second))
	data, err := io.ReadAll(client)
	if err != nil || !bytes.Contains(data, []byte(`"type":"error"`)) {
		t.Fatal(string(data), err)
	}
}

func TestControlNeverReportsConnectedForInvalidStartup(t *testing.T) {
	for _, request := range []string{
		`{"type":"peers"}`,
		`{"type":"connect","room_id":"../escape"}`,
		`{"type":"connect","room_id":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","control_url":"https://key@control.example"}`,
	} {
		svc := &service{rooms: make(map[string]*roomSession), pending: make(map[string]bool)}
		host, client := net.Pipe()
		done := make(chan struct{})
		go func() { svc.handle(context.Background(), host); close(done) }()
		client.SetDeadline(time.Now().Add(time.Second))
		if _, err := io.WriteString(client, request+"\n"); err != nil {
			t.Fatal(err)
		}
		data, err := io.ReadAll(client)
		client.Close()
		if err != nil || !bytes.Contains(data, []byte(`"type":"error"`)) || bytes.Contains(data, []byte(`"type":"connected"`)) {
			t.Fatal(string(data), err)
		}
		select {
		case <-done:
		case <-time.After(time.Second):
			t.Fatal("control handler leaked")
		}
		if len(svc.rooms) != 0 || len(svc.pending) != 0 {
			t.Fatal("invalid startup retained a session")
		}
	}
}
