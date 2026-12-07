package main

import (
	"bufio"
	"encoding/binary"
	"errors"
	"io"
	"net"
	"net/netip"
	"sync"
	"time"
)

const maxDatagram = 65507
const maxBinaryFrame = maxDatagram + 20

// Binary v1: BE u32 body length, u8 version=1, u8 family=4/6,
// BE u16 port, 4/16 address bytes, then the unmodified datagram payload.
func encodeDatagram(address netip.AddrPort, payload []byte) ([]byte, error) {
	if !address.IsValid() || address.Port() == 0 || address.Addr().IsUnspecified() || address.Addr().IsMulticast() || address.Addr().Zone() != "" || len(payload) > maxDatagram {
		return nil, errors.New("invalid datagram address or size")
	}
	ip := address.Addr().Unmap()
	family := byte(6)
	if ip.Is4() {
		family = 4
	}
	bytes := ip.AsSlice()
	body := make([]byte, 4+len(bytes)+len(payload))
	body[0] = 1
	body[1] = family
	binary.BigEndian.PutUint16(body[2:4], address.Port())
	copy(body[4:], bytes)
	copy(body[4+len(bytes):], payload)
	return body, nil
}
func decodeDatagram(body []byte) (netip.AddrPort, []byte, error) {
	if len(body) < 8 || len(body) > maxBinaryFrame || body[0] != 1 {
		return netip.AddrPort{}, nil, errors.New("invalid binary datagram frame")
	}
	size := 4
	if body[1] == 6 {
		size = 16
	} else if body[1] != 4 {
		return netip.AddrPort{}, nil, errors.New("invalid address family")
	}
	if len(body) < 4+size || len(body)-(4+size) > maxDatagram {
		return netip.AddrPort{}, nil, errors.New("invalid datagram length")
	}
	ip, ok := netip.AddrFromSlice(body[4 : 4+size])
	port := binary.BigEndian.Uint16(body[2:4])
	if !ok || port == 0 || ip.IsUnspecified() || ip.IsMulticast() {
		return netip.AddrPort{}, nil, errors.New("invalid address")
	}
	return netip.AddrPortFrom(ip, port), body[4+size:], nil
}
func readBinary(reader io.Reader) ([]byte, error) {
	var header [4]byte
	if _, err := io.ReadFull(reader, header[:]); err != nil {
		return nil, err
	}
	size := binary.BigEndian.Uint32(header[:])
	if size < 8 || size > maxBinaryFrame {
		return nil, errors.New("binary frame exceeds bounded datagram size")
	}
	body := make([]byte, size)
	_, err := io.ReadFull(reader, body)
	return body, err
}
func writeBinary(writer io.Writer, body []byte) error {
	if len(body) < 8 || len(body) > maxBinaryFrame {
		return errors.New("invalid binary frame length")
	}
	var header [4]byte
	binary.BigEndian.PutUint32(header[:], uint32(len(body)))
	if err := writeAll(writer, header[:]); err != nil {
		return err
	}
	return writeAll(writer, body)
}
func writeAll(writer io.Writer, data []byte) error {
	for len(data) > 0 {
		n, err := writer.Write(data)
		if err != nil {
			return err
		}
		if n == 0 {
			return io.ErrShortWrite
		}
		data = data[n:]
	}
	return nil
}
func (s *roomSession) allows(address netip.AddrPort) bool {
	if !address.IsValid() || address.Port() == 0 {
		return false
	}
	s.mu.RLock()
	defer s.mu.RUnlock()
	if s.closed {
		return false
	}
	for _, p := range s.peers {
		a, err := netip.ParseAddrPort(p.VirtualAddr)
		if err == nil && a.Addr() == address.Addr() {
			return true
		}
	}
	return false
}
func (v *service) bridge(conn net.Conn, reader *bufio.Reader, r request) {
	v.mu.Lock()
	session := v.rooms[r.Token]
	v.mu.Unlock()
	if session == nil || len(r.Token) != 64 {
		fail(conn, "invalid or expired datagram capability; reconnect control session")
		return
	}
	session.mu.Lock()
	if session.closed || len(session.sockets) >= 8 {
		session.mu.Unlock()
		fail(conn, "room is closed or reached its 8-datagram-socket limit")
		return
	}
	address := netip.AddrPortFrom(session.localIP, r.LocalPort).String()
	socket, err := session.server.ListenPacket("udp", address)
	if err != nil {
		session.mu.Unlock()
		fail(conn, "could not bind userspace tsnet UDP port; ensure it is not already bound")
		return
	}
	session.sockets[conn] = socket
	session.mu.Unlock()
	defer func() { socket.Close(); session.mu.Lock(); delete(session.sockets, conn); session.mu.Unlock() }()
	bound, err := netip.ParseAddrPort(socket.LocalAddr().String())
	if err != nil || bound.Port() == 0 {
		fail(conn, "tsnet returned an invalid bound UDP endpoint")
		return
	}
	bound = netip.AddrPortFrom(session.localIP, bound.Port())
	if respond(conn, response{Type: "datagram_bound", VirtualAddr: bound.String()}) != nil {
		return
	}
	pumpDatagrams(conn, reader, socket, session.allows)
}
func pumpDatagrams(conn net.Conn, reader io.Reader, socket net.PacketConn, allows func(netip.AddrPort) bool) {
	var finished sync.WaitGroup
	finished.Add(1)
	go func() {
		defer finished.Done()
		defer conn.Close()
		buffer := make([]byte, maxDatagram+1)
		for {
			length, from, err := socket.ReadFrom(buffer)
			if err != nil {
				return
			}
			address, err := netip.ParseAddrPort(from.String())
			if err != nil || length > maxDatagram || !allows(address) {
				continue
			}
			body, err := encodeDatagram(address, buffer[:length])
			if err != nil {
				return
			}
			conn.SetWriteDeadline(time.Now().Add(5 * time.Second))
			err = writeBinary(conn, body)
			conn.SetWriteDeadline(time.Time{})
			if err != nil {
				return
			}
		}
	}()
	for {
		body, err := readBinary(reader)
		if err != nil {
			break
		}
		address, payload, err := decodeDatagram(body)
		if err != nil {
			break
		}
		if !allows(address) {
			// Peer snapshots can change while QUIC still has a packet queued
			// for the old IP. Drop that datagram without killing other peers.
			continue
		}
		if _, err = socket.WriteTo(payload, net.UDPAddrFromAddrPort(address)); err != nil {
			break
		}
	}
	socket.Close()
	conn.Close()
	finished.Wait()
}
