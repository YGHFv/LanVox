"""Exercise a running production server without exposing credentials in logs."""
import json
import secrets
import sys
import urllib.error
import urllib.request


def smoke(base):
    opener = urllib.request.build_opener(urllib.request.ProxyHandler({}))

    def request(path, payload=None, token=None, expected=200):
        headers = {"Content-Type": "application/json"}
        if token:
            headers["Authorization"] = "Bearer " + token
        req = urllib.request.Request(base.rstrip("/") + path,
                                     data=json.dumps(payload).encode() if payload is not None else None,
                                     headers=headers)
        try:
            response = opener.open(req, timeout=5)
        except urllib.error.HTTPError as error:
            response = error
        with response:
            assert response.status == expected, "Unexpected HTTP status for " + path
            body = response.read(1024 * 1024 + 1)
            assert len(body) <= 1024 * 1024, "Oversized smoke response"
            return json.loads(body) if body else None

    request("/healthz")
    session = request("/api/v1/auth/register", {
        "username": "ci_" + secrets.token_hex(6),
        "password": secrets.token_urlsafe(24), "displayName": "CI smoke",
    }, expected=201)
    token = session["token"]
    assert session.get("relayV2Endpoint"), "Relay v2 must be configured for this smoke"
    room = request("/api/v1/rooms", {"roomName": "CI provisioned relay", "mode": "docker", "maxMembers": 6}, token, 201)
    assert room["mode"] == "docker" and room["ticketUri"].startswith("lanvox://v1/"), "Provisioned Docker ticket missing"
    rooms = request("/api/v1/rooms", token=token)
    assert any(item["roomId"] == room["roomId"] and item["ticketUri"] == room["ticketUri"] for item in rooms)
    request("/api/v1/auth/logout", {}, token, 204)
    request("/api/v1/rooms", token=token, expected=401)
    print("Server smoke passed: health, Bearer account, provisioned Docker room, persisted listing and logout.")


if __name__ == "__main__":
    smoke(sys.argv[1])
