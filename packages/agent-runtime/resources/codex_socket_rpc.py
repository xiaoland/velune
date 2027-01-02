"""Adapt a local Unix WebSocket to the Codex JSONL RPC transport."""
import base64
import hashlib
import os
import socket
import struct
import sys
import threading

sock = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
sock.connect(sys.argv[1])
key = base64.b64encode(os.urandom(16)).decode()
sock.sendall((f'GET / HTTP/1.1\r\nHost: localhost\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: {key}\r\nSec-WebSocket-Version: 13\r\n\r\n').encode())
reader = sock.makefile('rb')
status = reader.readline().split()
headers = {}
while True:
    line = reader.readline()
    if line in (b'\r\n', b''):
        break
    name, value = line.split(b':', 1)
    headers[name.lower()] = value.strip()
expected = base64.b64encode(hashlib.sha1((key + '258EAFA5-E914-47DA-95CA-C5AB0DC85B11').encode()).digest())
if len(status) < 2 or status[1] != b'101' or headers.get(b'sec-websocket-accept') != expected:
    raise RuntimeError('Codex socket refused WebSocket upgrade')

write_lock = threading.Lock()


def send_frame(opcode, payload):
    mask = os.urandom(4)
    length = len(payload)
    prefix = bytes([0x80 | opcode])
    if length < 126:
        prefix += bytes([0x80 | length])
    elif length <= 65535:
        prefix += b'\xfe' + struct.pack('!H', length)
    else:
        prefix += b'\xff' + struct.pack('!Q', length)
    with write_lock:
        sock.sendall(prefix + mask + bytes(byte ^ mask[i % 4] for i, byte in enumerate(payload)))


def forward_input():
    try:
        for line in sys.stdin.buffer:
            send_frame(1, line.rstrip(b'\r\n'))
        send_frame(8, b'')
    except OSError:
        pass
    finally:
        try:
            sock.shutdown(socket.SHUT_WR)
        except OSError:
            pass


def read_exact(length):
    value = reader.read(length)
    if len(value) != length:
        raise EOFError()
    return value


threading.Thread(target=forward_input, daemon=True).start()
fragments = bytearray()
try:
    while True:
        first, second = read_exact(2)
        opcode = first & 15
        size = second & 127
        if size == 126:
            size, = struct.unpack('!H', read_exact(2))
        elif size == 127:
            size, = struct.unpack('!Q', read_exact(8))
        if second & 128 or size > 64 * 1024 * 1024:
            raise RuntimeError('Invalid Codex WebSocket frame')
        data = read_exact(size)
        if opcode == 8:
            break
        if opcode == 9:
            send_frame(10, data)
            continue
        if opcode in (0, 1):
            fragments.extend(data)
            if len(fragments) > 64 * 1024 * 1024:
                raise RuntimeError('Codex WebSocket message too large')
            if first & 128:
                sys.stdout.buffer.write(fragments + b'\n')
                sys.stdout.buffer.flush()
                fragments.clear()
except EOFError:
    pass
finally:
    sock.close()
