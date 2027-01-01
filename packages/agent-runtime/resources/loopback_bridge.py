import os
import selectors
import signal
import socket
import struct
import sys

OPEN, DATA, EOF, CLOSE = range(1, 5)
HEADER = struct.Struct("!BII")
PAYLOAD_LIMIT = 65536
CONNECTION_LIMIT = 64
WRITE_LIMIT = 2 * 1024 * 1024
OUTPUT_HIGH = 512 * 1024
OUTPUT_LOW = OUTPUT_HIGH // 2


class StopBridge(Exception):
    pass


def stop_on_signal(_number, _frame):
    raise StopBridge


class Connection:
    def __init__(self, number, stream):
        self.number = number
        self.stream = stream
        self.pending = bytearray()
        self.guest_eof = False
        self.host_eof = False
        self.write_closed = False


class Bridge:
    def __init__(self, selector, listener):
        self.selector = selector
        self.listener = listener
        self.stdin = sys.stdin.fileno()
        self.stdout = sys.stdout.fileno()
        self.connections = {}
        self.next_number = 1
        self.incoming = bytearray()
        self.outgoing = bytearray()
        self.read_paused = False

    def watch(self, file, events, data):
        key = self.selector.get_map().get(file)
        if key is None:
            if events:
                self.selector.register(file, events, data)
        elif not events:
            self.selector.unregister(file)
        elif events != key.events:
            self.selector.modify(file, events, data)

    def watch_listener(self):
        accept = not self.read_paused and len(self.connections) < CONNECTION_LIMIT
        self.watch(self.listener, selectors.EVENT_READ if accept else 0, "listen")

    def watch_connection(self, connection):
        events = 0
        if not connection.guest_eof and not self.read_paused:
            events |= selectors.EVENT_READ
        if connection.pending:
            events |= selectors.EVENT_WRITE
        self.watch(connection.stream, events, connection)

    def pause_reads(self, paused):
        self.read_paused = paused
        self.watch_listener()
        for connection in self.connections.values():
            self.watch_connection(connection)

    def send_frame(self, kind, number, payload=b""):
        self.outgoing.extend(HEADER.pack(kind, number, len(payload)))
        self.outgoing.extend(payload)
        self.watch(self.stdout, selectors.EVENT_WRITE, "stdout")
        if not self.read_paused and len(self.outgoing) >= OUTPUT_HIGH:
            self.pause_reads(True)

    def write_stdout(self):
        try:
            count = os.write(self.stdout, self.outgoing)
        except BlockingIOError:
            return
        del self.outgoing[:count]
        if not self.outgoing:
            self.watch(self.stdout, 0, "stdout")
        if self.read_paused and len(self.outgoing) <= OUTPUT_LOW:
            self.pause_reads(False)

    def accept(self):
        if self.read_paused or len(self.connections) >= CONNECTION_LIMIT:
            return
        try:
            stream, _ = self.listener.accept()
        except BlockingIOError:
            return
        stream.setblocking(False)
        stream.setsockopt(socket.IPPROTO_TCP, socket.TCP_NODELAY, 1)
        number = self.next_number
        while number in self.connections:
            number = number % 0xFFFFFFFF + 1
        self.next_number = number % 0xFFFFFFFF + 1
        connection = Connection(number, stream)
        self.connections[number] = connection
        self.send_frame(OPEN, number)
        self.watch_connection(connection)
        self.watch_listener()

    def close(self, connection):
        del self.connections[connection.number]
        self.watch(connection.stream, 0, connection)
        connection.stream.close()
        self.watch_listener()

    def abort(self, connection):
        self.send_frame(CLOSE, connection.number)
        self.close(connection)

    def update(self, connection):
        if connection.host_eof and not connection.pending and not connection.write_closed:
            connection.stream.shutdown(socket.SHUT_WR)
            connection.write_closed = True
        if connection.guest_eof and connection.write_closed:
            self.close(connection)
        else:
            self.watch_connection(connection)

    def socket_ready(self, connection, events):
        if connection.number not in self.connections:
            return
        try:
            if events & selectors.EVENT_WRITE and connection.pending:
                try:
                    count = connection.stream.send(connection.pending)
                except BlockingIOError:
                    count = 0
                del connection.pending[:count]
            if events & selectors.EVENT_READ and not self.read_paused:
                try:
                    data = connection.stream.recv(PAYLOAD_LIMIT)
                except BlockingIOError:
                    data = None
                if data == b"":
                    connection.guest_eof = True
                    self.send_frame(EOF, connection.number)
                elif data:
                    self.send_frame(DATA, connection.number, data)
            self.update(connection)
        except OSError:
            self.abort(connection)

    def receive(self, kind, number, payload):
        connection = self.connections.get(number)
        if connection is None:
            return
        if kind == CLOSE:
            self.close(connection)
        elif kind == DATA:
            if connection.host_eof or len(connection.pending) + len(payload) > WRITE_LIMIT:
                self.abort(connection)
            else:
                connection.pending.extend(payload)
                self.watch_connection(connection)
        elif kind == EOF:
            connection.host_eof = True
            try:
                self.update(connection)
            except OSError:
                self.abort(connection)

    def read_stdin(self):
        try:
            data = os.read(self.stdin, PAYLOAD_LIMIT)
        except BlockingIOError:
            return
        if not data:
            raise StopBridge
        self.incoming.extend(data)
        offset = 0
        while len(self.incoming) - offset >= HEADER.size:
            kind, number, size = HEADER.unpack_from(self.incoming, offset)
            valid = (kind == DATA and 0 < size <= PAYLOAD_LIMIT) or (
                kind in (EOF, CLOSE) and size == 0
            )
            if not valid:
                raise StopBridge
            start = offset + HEADER.size
            end = start + size
            if end > len(self.incoming):
                break
            self.receive(kind, number, self.incoming[start:end])
            offset = end
        del self.incoming[:offset]

    def run(self):
        try:
            os.set_blocking(self.stdin, False)
            os.set_blocking(self.stdout, False)
            self.watch(self.stdin, selectors.EVENT_READ, "stdin")
            self.watch_listener()
            while True:
                for key, events in self.selector.select():
                    if key.data == "listen":
                        self.accept()
                    elif key.data == "stdin":
                        self.read_stdin()
                    elif key.data == "stdout":
                        self.write_stdout()
                    else:
                        self.socket_ready(key.data, events)
        finally:
            for connection in self.connections.values():
                connection.stream.close()


def main():
    for sig in (signal.SIGTERM, signal.SIGINT):
        signal.signal(sig, stop_on_signal)
    with selectors.DefaultSelector() as selector, socket.socket(socket.AF_INET, socket.SOCK_STREAM) as listener:
        listener.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
        listener.bind(("127.0.0.1", 0))
        listener.listen(64)
        listener.setblocking(False)
        sys.stdout.buffer.write(f"VELUNE_LOOPBACK_READY {listener.getsockname()[1]}\n".encode("ascii"))
        sys.stdout.buffer.flush()
        Bridge(selector, listener).run()


try:
    main()
except (StopBridge, BrokenPipeError):
    pass
except OSError:
    sys.stderr.write("VELUNE_LOOPBACK_ERROR socket_or_pipe\n")
    sys.exit(1)
