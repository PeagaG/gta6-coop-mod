#!/usr/bin/env python3
"""Relay UDP + Servidor de Host-Save (VCP1/VCP2/VCP3/VCPN/VCPE) para rodar na VPS.

Compativel 100% com clientes antigos (VCP1/VCP2/VCPH/VCPR) e com o novo
GTA VI Co-op Mod DLL Universal (VCP3 jogadores, VCPN batch de 24 NPCs/carros,
VCPE eventos de tiro/dano/revive/swap/wanted + troca de Save do Host via HTTP).

Portas:
  - UDP 7777: relay de pacotes em tempo real (MTU ate 1400 bytes)
  - TCP 7778:
      GET  /                   -> status e contadores
      GET  /salas              -> lista JSON de salas publicas (+ tem_save)
      POST /save/<room_key>    -> upload do .zip do save do Host (ate 25 MiB)
      GET  /save/<room_key>    -> download do .zip do save do Host
      DELETE /save/<room_key>  -> remove save da sala
"""

import argparse
import hashlib
import http.server
import json
import os
import re
import socket
import struct
import threading
import time
from pathlib import Path

MAGICS = (b"VCP1", b"VCP2", b"VCP3", b"VCPN", b"VCPE")
HELLO = b"VCPH"
ROSTER = b"VCPR"
MAX_PACKET = 1400
CLIENT_TTL_S = 10.0
MAX_CLIENTS = 32
NAME_LEN = 16
ROOM_NAME_LEN = 32

SAVE_DIR = Path(os.environ.get("COOP_SAVE_DIR", "/tmp/coop_saves"))
MAX_SAVE_BYTES = 25 * 1024 * 1024  # 25 MiB
SAVE_TTL_S = 1800.0  # 30 minutos
SAFE_KEY_RE = re.compile(r"^[a-zA-Z0-9_-]{1,64}$")

STATS = {
    "udp_total": 0,
    "udp_validos": 0,
    "repassados": 0,
    "online": 0,
    "salas": 0,
    "saves_ativos": 0,
    "inicio": time.time(),
}
PUBLIC_ROOMS: list = []
SAVES_LOCK = threading.Lock()
# key_str -> {"path": Path, "size": int, "sha256": str, "ts": float, "protag": str, "host": str}
SAVES_META: dict[str, dict] = {}


def sanitize_key(raw: str) -> str | None:
    key = raw.strip().split("?", 1)[0]
    if not SAFE_KEY_RE.match(key):
        return None
    return key.lower()


def cleanup_expired_saves() -> None:
    now = time.time()
    with SAVES_LOCK:
        for key, meta in list(SAVES_META.items()):
            if now - meta["ts"] > SAVE_TTL_S:
                try:
                    meta["path"].unlink(missing_ok=True)
                except OSError:
                    pass
                del SAVES_META[key]
        STATS["saves_ativos"] = len(SAVES_META)


class RelayHTTPHandler(http.server.BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def log_message(self, fmt: str, *args) -> None:
        # Log conciso apenas para operacoes de save
        if "/save/" in self.path:
            print(f"coop-relay-http: {self.address_string()} {fmt % args}", flush=True)

    def _send_bytes(self, status: int, content_type: str, body: bytes, extra_headers: dict | None = None) -> None:
        self.send_response(status)
        self.send_header("Content-Type", content_type)
        self.send_header("Content-Length", str(len(body)))
        self.send_header("Connection", "close")
        if extra_headers:
            for k, v in extra_headers.items():
                self.send_header(k, v)
        self.end_headers()
        if body:
            self.wfile.write(body)

    def _send_json(self, status: int, obj: object) -> None:
        body = json.dumps(obj, ensure_ascii=False).encode("utf-8")
        self._send_bytes(status, "application/json; charset=utf-8", body)

    def do_GET(self) -> None:
        path = self.path.split("?", 1)[0]
        if path == "/salas":
            self._send_json(200, PUBLIC_ROOMS)
            return

        if path.startswith("/save/"):
            key = sanitize_key(path[len("/save/"):])
            if not key:
                self._send_json(400, {"ok": False, "error": "invalid room key"})
                return
            cleanup_expired_saves()
            with SAVES_LOCK:
                meta = SAVES_META.get(key)
            if not meta or not meta["path"].exists():
                self._send_json(404, {"ok": False, "error": "save not found"})
                return
            try:
                data = meta["path"].read_bytes()
            except OSError:
                self._send_json(500, {"ok": False, "error": "read failed"})
                return
            self._send_bytes(
                200,
                "application/zip",
                data,
                {
                    "X-Save-Sha256": meta["sha256"],
                    "X-Host-Protag": meta.get("protag", "unknown"),
                    "X-Host-Name": meta.get("host", "host"),
                },
            )
            return

        up = int(time.time() - STATS["inicio"])
        body = (
            f"coop-relay v3 ok; no ar ha {up} s; online={STATS['online']}; salas={STATS['salas']}; "
            f"saves={STATS['saves_ativos']}; udp_total={STATS['udp_total']}; "
            f"udp_validos={STATS['udp_validos']}; repassados={STATS['repassados']}\n"
        ).encode("utf-8")
        self._send_bytes(200, "text/plain; charset=utf-8", body)

    def do_POST(self) -> None:
        path = self.path.split("?", 1)[0]
        if not path.startswith("/save/"):
            self._send_json(404, {"ok": False, "error": "not found"})
            return
        key = sanitize_key(path[len("/save/"):])
        if not key:
            self._send_json(400, {"ok": False, "error": "invalid room key"})
            return
        try:
            length = int(self.headers.get("Content-Length", "0"))
        except ValueError:
            self._send_json(400, {"ok": False, "error": "invalid content-length"})
            return
        if length <= 4 or length > MAX_SAVE_BYTES:
            self._send_json(413, {"ok": False, "error": f"size must be 5..{MAX_SAVE_BYTES} bytes"})
            return

        body = self.rfile.read(length)
        if len(body) != length:
            self._send_json(400, {"ok": False, "error": "truncated upload"})
            return
        if not body.startswith(b"PK\x03\x04"):
            self._send_json(400, {"ok": False, "error": "expected zip archive"})
            return

        SAVE_DIR.mkdir(parents=True, exist_ok=True)
        sha = hashlib.sha256(body).hexdigest()
        protag = re.sub(r"[^a-zA-Z0-9_-]", "", self.headers.get("X-Host-Protag", "jason"))[:16] or "jason"
        host_name = re.sub(r"[^a-zA-Z0-9 _.-]", "", self.headers.get("X-Host-Name", "host"))[:24] or "host"
        dst = SAVE_DIR / f"{key}.zip"
        tmp = SAVE_DIR / f"{key}.zip.tmp"
        try:
            tmp.write_bytes(body)
            tmp.replace(dst)
        except OSError as err:
            self._send_json(500, {"ok": False, "error": f"disk write failed: {err}"})
            return

        with SAVES_LOCK:
            SAVES_META[key] = {
                "path": dst,
                "size": len(body),
                "sha256": sha,
                "ts": time.time(),
                "protag": protag,
                "host": host_name,
            }
            STATS["saves_ativos"] = len(SAVES_META)

        self._send_json(200, {"ok": True, "room_key": key, "bytes": len(body), "sha256": sha})

    def do_DELETE(self) -> None:
        path = self.path.split("?", 1)[0]
        if not path.startswith("/save/"):
            self._send_json(404, {"ok": False, "error": "not found"})
            return
        key = sanitize_key(path[len("/save/"):])
        if not key:
            self._send_json(400, {"ok": False, "error": "invalid room key"})
            return
        with SAVES_LOCK:
            meta = SAVES_META.pop(key, None)
            STATS["saves_ativos"] = len(SAVES_META)
        if meta:
            try:
                meta["path"].unlink(missing_ok=True)
            except OSError:
                pass
        self._send_json(200, {"ok": True, "deleted": meta is not None})


def status_server(host: str, port: int) -> None:
    SAVE_DIR.mkdir(parents=True, exist_ok=True)
    srv = http.server.ThreadingHTTPServer((host, port), RelayHTTPHandler)
    srv.daemon_threads = True
    srv.serve_forever()


class Client:
    __slots__ = ("seen", "room", "name", "joined", "count", "room_name")

    def __init__(self, now: float) -> None:
        self.seen = now
        self.room = 0
        self.name = b""
        self.joined = now
        self.count = 0
        self.room_name = b""


def public_rooms(clients: dict, room_max: int) -> list:
    rooms: dict = {}
    for c in clients.values():
        rooms.setdefault(c.room, []).append(c)
    out = []
    with SAVES_LOCK:
        saves_snap = {k: (v["size"], v["sha256"], v["protag"]) for k, v in SAVES_META.items()}
    for room_id, members in rooms.items():
        members.sort(key=lambda c: c.joined)
        name = next((c.room_name for c in members if c.room_name), b"")
        if not name:
            continue
        rkey = f"{room_id:016x}"
        sv = saves_snap.get(rkey)
        out.append(
            {
                "sala": name.decode(errors="replace"),
                "room_key": rkey,
                "host": members[0].name.decode(errors="replace") or "?",
                "jogadores": [c.name.decode(errors="replace") or "?" for c in members],
                "online": len(members),
                "max": room_max,
                "tem_save": sv is not None,
                "save_kb": round(sv[0] / 1024, 1) if sv else 0,
                "host_protag": sv[2] if sv else "unknown",
            }
        )
    out.sort(key=lambda r: r["sala"].lower())
    return out


def roster_packets(clients: dict, room: int, room_max: int) -> dict:
    members = sorted((c.joined, a) for a, c in clients.items() if c.room == room)
    names = b"".join(clients[a].name.ljust(NAME_LEN, b"\0")[:NAME_LEN] for _, a in members)
    out = {}
    for i, (_, a) in enumerate(members):
        out[a] = ROSTER + struct.pack("<BBBB", len(members), room_max, i, len(members)) + names
    return out


def main() -> None:
    parser = argparse.ArgumentParser(description="Relay UDP + Host-Save do GTA VI Co-op (v3)")
    parser.add_argument("--host", default=os.environ.get("RELAY_HOST", "0.0.0.0"))
    parser.add_argument("--port", type=int, default=int(os.environ.get("RELAY_PORT", "7777")))
    parser.add_argument("--status-port", type=int, default=int(os.environ.get("RELAY_STATUS_PORT", "0")))
    parser.add_argument("--room-max", type=int, default=int(os.environ.get("RELAY_ROOM_MAX", "4")))
    args = parser.parse_args()
    room_max = max(2, min(args.room_max, 6))

    if args.status_port:
        threading.Thread(target=status_server, args=(args.host, args.status_port), daemon=True).start()
        print(f"coop-relay v3: HTTP/save em TCP {args.host}:{args.status_port}", flush=True)

    sock = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
    sock.bind((args.host, args.port))
    sock.settimeout(0.25)
    print(f"coop-relay v3: UDP {args.host}:{args.port} (max_pkt={MAX_PACKET}, room_max={room_max})", flush=True)

    clients: dict[tuple[str, int], Client] = {}
    last_report = time.monotonic()
    last_roster = 0.0

    def send_roster(room: int) -> None:
        for a, pkt in roster_packets(clients, room, room_max).items():
            try:
                sock.sendto(pkt, a)
            except OSError:
                pass

    while True:
        now = time.monotonic()
        try:
            data, addr = sock.recvfrom(MAX_PACKET + 1)
        except socket.timeout:
            data, addr = b"", None
        except OSError as err:
            print(f"coop-relay: erro de socket ignorado: {err}", flush=True)
            continue

        changed_rooms = set()
        for a, c in list(clients.items()):
            if now - c.seen > CLIENT_TTL_S:
                del clients[a]
                changed_rooms.add(c.room)
                print(f"coop-relay: saiu {a[0]}:{a[1]} sala={c.room:016x} ({len(clients)} online)", flush=True)

        if addr is not None:
            STATS["udp_total"] += 1
        tag = data[:4]
        if addr is not None and len(data) <= MAX_PACKET and (tag in MAGICS or tag == HELLO):
            STATS["udp_validos"] += 1
            c = clients.get(addr)
            if c is None:
                if len(clients) >= MAX_CLIENTS:
                    continue
                room = struct.unpack_from("<Q", data, 4)[0] if tag == HELLO and len(data) >= 12 else 0
                if sum(1 for o in clients.values() if o.room == room) >= room_max:
                    try:
                        sock.sendto(ROSTER + struct.pack("<BBBB", room_max, room_max, 255, 0), addr)
                    except OSError:
                        pass
                    continue
                c = Client(now)
                c.room = room
                clients[addr] = c
                changed_rooms.add(room)
                print(f"coop-relay: entrou {addr[0]}:{addr[1]} sala={room:016x} ({len(clients)} online)", flush=True)
            c.seen = now
            c.count += 1
            if tag == HELLO:
                if len(data) >= 12:
                    room = struct.unpack_from("<Q", data, 4)[0]
                    if room != c.room:
                        changed_rooms.update((c.room, room))
                        c.room = room
                name = data[12 : 12 + NAME_LEN].split(b"\0", 1)[0]
                start = 12 + NAME_LEN
                c.room_name = data[start : start + ROOM_NAME_LEN].split(b"\0", 1)[0] if len(data) > start else b""
                if name != c.name:
                    c.name = name
                    changed_rooms.add(c.room)
            else:
                for other, oc in clients.items():
                    if other != addr and oc.room == c.room:
                        try:
                            sock.sendto(data, other)
                            STATS["repassados"] += 1
                        except OSError:
                            pass

        STATS["online"] = len(clients)
        STATS["salas"] = len({c.room for c in clients.values()})
        for room in changed_rooms:
            send_roster(room)
        if now - last_roster >= 1.0:
            last_roster = now
            for room in {c.room for c in clients.values()}:
                send_roster(room)
            PUBLIC_ROOMS[:] = public_rooms(clients, room_max)
            cleanup_expired_saves()

        if now - last_report >= 60.0:
            last_report = now
            if clients:
                resumo = ", ".join(
                    f"{a[0]}:{a[1]}({c.name.decode(errors='replace') or '?'})={c.count}" for a, c in clients.items()
                )
                print(f"coop-relay: {len(clients)} online; pacotes/min: {resumo}", flush=True)
            for c in clients.values():
                c.count = 0


if __name__ == "__main__":
    main()
