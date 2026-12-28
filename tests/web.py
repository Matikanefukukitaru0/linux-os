"""Stands in for servers on the internet, so that fetching things from them can
be tested without the internet, and with everything that can go wrong on the way.

`Web(folder, hosts)` serves in this process. The test PC reaches it as
10.0.2.100: QEMU starts this file with a port number for every connection, and
it passes on what is said."""
import http.server, os, re, socket, ssl, subprocess, sys, threading


def certificates(d, hosts):
    """An authority of our own, and a server that it vouches for."""
    run = lambda *a: subprocess.run(["openssl", *a], check=True, capture_output=True, cwd=d)
    run("req", "-x509", "-newkey", "rsa:2048", "-nodes", "-days", "30", "-keyout", "ca.key", "-out", "ca.pem", "-subj", "/CN=Test Authority")
    run("req", "-newkey", "rsa:2048", "-nodes", "-keyout", "web.key", "-out", "web.csr", "-subj", "/CN=test")
    with open(f"{d}/ext", "w") as f:
        f.write("subjectAltName=" + ",".join(f"DNS:{h}" for h in hosts) + "\nextendedKeyUsage=serverAuth\nbasicConstraints=CA:FALSE\n")
    run("x509", "-req", "-in", "web.csr", "-CA", "ca.pem", "-CAkey", "ca.key", "-CAcreateserial", "-days", "20", "-out", "web.pem", "-extfile", "ext")


class Web:
    def __init__(self, d, hosts):
        self.folder, self.hosts = d, hosts
        certificates(d, hosts)
        # break the connection after so many bytes of a large file, this many times
        self.cut, self.cuts = 0, 0
        # bytes per second, or 0 for as fast as it goes
        self.pace = 0
        self.asked = []
        self.sent = 0
        me = self

        class Handler(http.server.BaseHTTPRequestHandler):
            protocol_version = "HTTP/1.1"

            def do_GET(self):
                me.asked.append((self.headers["Host"], self.path, self.headers["Range"], self.headers["User-Agent"]))
                a = me.answer(self.path)
                if a is None:
                    return self.send_error(404)
                if isinstance(a, str):
                    self.send_response(302)
                    self.send_header("Location", a)
                    self.send_header("Content-Length", "0")
                    return self.end_headers()
                data, large = a
                start, end = 0, len(data)
                if r := re.fullmatch(r"bytes=(\d+)-(\d*)", self.headers["Range"] or ""):
                    start, end = int(r[1]), min(end, int(r[2]) + 1 if r[2] else end)
                    self.send_response(206)
                    self.send_header("Content-Range", f"bytes {start}-{end - 1}/{len(data)}")
                else:
                    self.send_response(200)
                self.send_header("Content-Length", str(end - start))
                self.end_headers()
                sent = 0
                while start + sent < end:
                    if large and me.cuts and sent >= me.cut:
                        me.cuts -= 1
                        self.close_connection = True
                        self.connection.shutdown(socket.SHUT_RDWR)
                        return
                    part = data[start + sent : min(end, start + sent + 16384)]
                    self.wfile.write(part)
                    sent += len(part)
                    if large:
                        me.sent += len(part)
                        if me.pace:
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

    def answer(self, path):
        """What is there, and whether it is a large file; or the address where it is; or None."""

    def lead(self, v):
        """The names of these servers lead here."""
        v.sh(f"(cat /etc/hosts; for h in {' '.join(self.hosts)}; do echo 10.0.2.100 $h; done) > /run/hosts; mount --bind /run/hosts /etc/hosts")

    def vouch(self, v):
        """The PC believes the authority that vouches for them."""
        with open(f"{self.folder}/ca.pem") as f:
            v.sh(f"cat > /run/ca.pem <<'X'\n{f.read()}\nX\nchmod 644 /run/ca.pem; mount --bind /run/ca.pem /etc/ssl/certs/ca-certificates.crt")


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
