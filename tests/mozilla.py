"""Stands in for Mozilla's servers, so that getting Firefox can be tested without
the internet, and with everything that can go wrong on the way.

`Mozilla(folder, archive)` serves in this process. The test PC reaches it as
10.0.2.100: QEMU starts this file with a port number for every connection, and
it passes on what is said."""
import hashlib, http.server, json, os, socket, ssl, subprocess, sys, threading

HOSTS = ["product-details.mozilla.org", "download-installer.cdn.mozilla.net"]
VERSION = "199.0.1"


def certificates(d):
    """An authority of our own, and a server that it vouches for."""
    run = lambda *a: subprocess.run(["openssl", *a], check=True, capture_output=True, cwd=d)
    run("req", "-x509", "-newkey", "rsa:2048", "-nodes", "-days", "30", "-keyout", "ca.key", "-out", "ca.pem", "-subj", "/CN=Test Authority")
    run("req", "-newkey", "rsa:2048", "-nodes", "-keyout", "web.key", "-out", "web.csr", "-subj", "/CN=test")
    with open(f"{d}/ext", "w") as f:
        f.write("subjectAltName=" + ",".join(f"DNS:{h}" for h in HOSTS) + "\nextendedKeyUsage=serverAuth\nbasicConstraints=CA:FALSE\n")
    run("x509", "-req", "-in", "web.csr", "-CA", "ca.pem", "-CAkey", "ca.key", "-CAcreateserial", "-days", "20", "-out", "web.pem", "-extfile", "ext")


class Mozilla:
    def __init__(self, d, archive):
        certificates(d)
        self.data = archive
        self.sum = hashlib.sha512(archive).hexdigest()
        # break the connection after so many bytes, this many times
        self.cut, self.cuts = 0, 0
        # bytes per second, or 0 for as fast as it goes
        self.pace = 0
        self.asked = []
        me = self

        class Handler(http.server.BaseHTTPRequestHandler):
            protocol_version = "HTTP/1.1"

            def do_GET(self):
                me.asked.append((self.headers["Host"], self.path, self.headers["Range"], self.headers["User-Agent"]))
                name = f"/pub/firefox/releases/{VERSION}"
                if self.path == "/1.0/firefox_versions.json":
                    return self.send(json.dumps({"FIREFOX_ESR": "100.0esr", "LATEST_FIREFOX_VERSION": VERSION}).encode())
                if self.path == f"{name}/SHA512SUMS":
                    return self.send("".join(f"{me.sum}  linux-x86_64/{l}/firefox-{VERSION}.tar.xz\n" for l in ("de", "en-US")).encode())
                if self.path in (f"{name}/linux-x86_64/{l}/firefox-{VERSION}.tar.xz" for l in ("de", "en-US")):
                    return self.send(me.data, large=True)
                self.send_error(404)

            def send(self, data, large=False):
                start = 0
                if r := self.headers["Range"]:
                    start = int(r.removeprefix("bytes=").rstrip("-"))
                    self.send_response(206)
                    self.send_header("Content-Range", f"bytes {start}-{len(data) - 1}/{len(data)}")
                else:
                    self.send_response(200)
                self.send_header("Content-Length", str(len(data) - start))
                self.end_headers()
                sent = 0
                while start + sent < len(data):
                    if large and me.cuts and sent >= me.cut:
                        me.cuts -= 1
                        self.close_connection = True
                        self.connection.shutdown(socket.SHUT_RDWR)
                        return
                    part = data[start + sent : start + sent + 16384]
                    self.wfile.write(part)
                    sent += len(part)
                    if large and me.pace:
                        threading.Event().wait(len(part) / me.pace)

            def log_message(self, *_):
                pass

        self.http = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Handler)
        self.http.daemon_threads = True
        self.http.handle_error = lambda *_: None  # somebody hung up
        t = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
        t.load_cert_chain(f"{d}/web.pem", f"{d}/web.key")
        # the greeting happens in the connection's own thread, not in everybody's way
        self.http.socket = t.wrap_socket(self.http.socket, server_side=True, do_handshake_on_connect=False)
        threading.Thread(target=self.http.serve_forever, daemon=True).start()
        self.net = f",guestfwd=tcp:10.0.2.100:443-cmd:{sys.executable} -I {os.path.abspath(__file__)} {self.http.server_address[1]}"


def pass_on(port):
    s = socket.create_connection(("127.0.0.1", port))

    def up():
        while d := os.read(0, 65536):
            s.sendall(d)
        s.shutdown(socket.SHUT_WR)

    threading.Thread(target=up, daemon=True).start()
    try:
        while d := s.recv(65536):
            while d:
                d = d[os.write(1, d) :]
    except OSError:
        pass
    os._exit(0)


if __name__ == "__main__":
    pass_on(int(sys.argv[1]))
