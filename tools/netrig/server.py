#!/usr/bin/env python3
"""The web server of the net rig: files, whole or by the range asked for, and faults on demand.

usage: server.py FOLDER

Serves the files in FOLDER/www on a port of this machine that it picks itself, and writes
the port to FOLDER/port once it listens. Every request is noted in FOLDER/requests.log,
with the range it asked for. The first word of the path says how the file is handed over:

  /files/NAME   as it is
  /slow/NAME    after three seconds
  /gone/NAME    not at all: 403, as for a stream that has run out
  /cut/NAME     the connection is dropped a third of the way into what was asked for,
                unless that starts past the middle of the file. A reader that asks again
                from where it stood gets to the end in three goes.

netrig.sh starts this and stops it again.
"""
import os
import re
import sys
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

folder = sys.argv[1]
lock = threading.Lock()


class Handler(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def log_message(self, *args):
        pass

    def do_GET(self):
        path = self.path.split("?")[0]
        asked = self.headers.get("Range")
        with lock, open(os.path.join(folder, "requests.log"), "a") as log:
            log.write(f"{time.time():.3f} {path} {asked}\n")
        found = re.match(r"^/(files|slow|gone|cut)/([A-Za-z0-9_.-]+)$", path)
        if not found:
            return self.send_error(404)
        how, name = found.groups()
        file = os.path.join(folder, "www", name)
        if how == "gone":
            return self.send_error(403)
        if not os.path.isfile(file):
            return self.send_error(404)
        if how == "slow":
            time.sleep(3)
        size = os.path.getsize(file)
        start, end = 0, size - 1
        span = re.match(r"bytes=(\d+)-(\d*)", asked or "")
        if span:
            start = int(span.group(1))
            if span.group(2):
                end = min(int(span.group(2)), size - 1)
            if start >= size:
                self.send_response(416)
                self.send_header("Content-Range", f"bytes */{size}")
                self.send_header("Content-Length", "0")
                return self.end_headers()
            self.send_response(206)
            self.send_header("Content-Range", f"bytes {start}-{end}/{size}")
        else:
            self.send_response(200)
        length = end - start + 1
        self.send_header("Content-Length", str(length))
        self.send_header("Accept-Ranges", "bytes")
        self.send_header("Content-Type", "application/octet-stream")
        self.end_headers()
        send = length // 3 if how == "cut" and start < size // 2 else length
        try:
            with open(file, "rb") as data:
                data.seek(start)
                left = send
                while left > 0:
                    piece = data.read(min(65536, left))
                    if not piece:
                        break
                    self.wfile.write(piece)
                    left -= len(piece)
            self.wfile.flush()
        except (BrokenPipeError, ConnectionResetError):
            return
        if send < length:
            self.close_connection = True
            try:
                self.connection.shutdown(2)
            except OSError:
                pass


server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
with open(os.path.join(folder, "port.new"), "w") as port:
    port.write(str(server.server_address[1]))
os.rename(os.path.join(folder, "port.new"), os.path.join(folder, "port"))
server.serve_forever()
