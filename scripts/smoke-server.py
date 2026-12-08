"""Exercise a fresh production server without exposing credentials in logs."""
import json
import secrets
import sys
import urllib.error
import urllib.request


def ticket_bootstrap_peers(uri):
    """Read the Base58/CBOR room ticket using only Python's standard library."""
    prefix = "lanvox://v1/"
    assert uri.startswith(prefix), "Invalid ticket prefix"
    alphabet = "123456789ABCDEFGHJKLMNPQRSTUVWXYZabcdefghijkmnopqrstuvwxyz"
    encoded = uri[len(prefix):]
    number = 0
    for char in encoded:
        number = number * 58 + alphabet.index(char)
    data = b"\0" * (len(encoded) - len(encoded.lstrip("1")))
    data += number.to_bytes((number.bit_length() + 7) // 8, "big")
    cursor = 0

    def take(length):
        nonlocal cursor
        assert 0 <= length <= len(data) - cursor, "Invalid CBOR ticket length"
        result = data[cursor:cursor + length]
        cursor += length
        return result

    def read():
        first = take(1)[0]
        major, length = first >> 5, first & 31
        if major == 7 and length in (20, 21, 22):
            return {20: False, 21: True, 22: None}[length]
        if length >= 24:
            assert length in (24, 25, 26, 27), "Unsupported CBOR ticket item"
            length = int.from_bytes(take(1 << (length - 24)), "big")
        if major == 0:
            return length
        if major == 1:
            return -1 - length
        if major in (2, 3):
            value = take(length)
            return value if major == 2 else value.decode("utf-8")
        if major == 4:
            return [read() for _ in range(length)]
        if major == 5:
            return {read(): read() for _ in range(length)}
        raise AssertionError("Unsupported CBOR ticket item")

    ticket = read()
    assert cursor == len(data) and ticket["version"] == 1, "Invalid CBOR ticket"
    return ticket["bootstrap_peers"]


def smoke(base):
    opener = urllib.request.build_opener(urllib.request.ProxyHandler({}))

    def request(path, payload=None, token=None, expected=200, method=None,
                expected_type="application/json"):
        headers = {"Content-Type": "application/json"}
        if token:
            headers["Authorization"] = "Bearer " + token
        req = urllib.request.Request(base.rstrip("/") + path,
                                     data=json.dumps(payload).encode() if payload is not None else None,
                                     headers=headers, method=method)
        try:
            response = opener.open(req, timeout=5)
        except urllib.error.HTTPError as error:
            response = error
        with response:
            assert response.status == expected, "Unexpected HTTP status for " + path
            body = response.read(1024 * 1024 + 1)
            assert len(body) <= 1024 * 1024, "Oversized smoke response"
            if not body:
                return None
            assert response.headers.get_content_type() == expected_type, "Unexpected content type for " + path
            return json.loads(body) if expected_type == "application/json" else body.decode("utf-8")

    request("/healthz")
    html = request("/admin", expected_type="text/html")
    assert "<html" in html.lower(), "Admin HTML missing"
    session = request("/api/v1/auth/register", {
        "username": "ci_" + secrets.token_hex(6),
        "password": secrets.token_urlsafe(24), "displayName": "CI smoke",
    }, expected=201)
    token = session["token"]
    assert session["account"]["role"] == "owner", "Run this smoke against a fresh data directory"
    overview = request("/api/v1/admin/overview", token=token)
    assert overview["health"]["adminWebEnabled"], "Admin overview missing"
    assert session.get("relayV2Endpoint"), "Relay v2 must be configured for this smoke"
    room = request("/api/v1/rooms", {"roomName": "CI provisioned relay", "mode": "docker", "maxMembers": 6}, token, 201)
    assert room["mode"] == "docker" and room["ticketUri"].startswith("lanvox://v1/"), "Provisioned Docker ticket missing"
    rooms = request("/api/v1/rooms", token=token)
    assert any(item["roomId"] == room["roomId"] and item["ticketUri"] == room["ticketUri"] for item in rooms)
    group = request("/api/v1/admin/easytier-groups", {
        "name": "CI smoke nodes", "priority": 0,
        "nodes": ["tcp://smoke.example:11010", "udp://[2001:db8::1]:11010"],
    }, token, 201)
    easytier_room = None
    try:
        easytier_room = request("/api/v1/rooms", {
            "roomName": "CI multi-group EasyTier", "mode": "easytier", "maxMembers": 6,
        }, token, 201)
        peers = ticket_bootstrap_peers(easytier_room["ticketUri"])
        assert easytier_room["assistedRelay"] and all(node in peers for node in group["nodes"]), "EasyTier ticket nodes missing"
    finally:
        if easytier_room:
            request("/api/v1/rooms/" + easytier_room["roomId"], token=token, expected=204, method="DELETE")
        request("/api/v1/admin/easytier-groups/" + group["id"], token=token, expected=204, method="DELETE")
        request("/api/v1/rooms/" + room["roomId"], token=token, expected=204, method="DELETE")
    request("/api/v1/auth/logout", {}, token, 204)
    request("/api/v1/rooms", token=token, expected=401)
    print("Server smoke passed: health, Web Admin HTML, Owner overview, EasyTier group/ticket/cleanup, provisioned Docker room, persisted listing and logout.")


if __name__ == "__main__":
    smoke(sys.argv[1])
