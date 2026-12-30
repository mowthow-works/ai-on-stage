"""Run the existing HTTP contract against a temporary loopback TLS proxy."""
import http.client
import http.server
import os
from pathlib import Path
import ssl
import subprocess
import tempfile
import threading
import time
import urllib.request
from contextlib import contextmanager
import test_http as suite


class Proxy(http.server.BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass

    def do_GET(self):
        body = self.rfile.read(int(self.headers.get("Content-Length", 0)))
        upstream = http.client.HTTPConnection(self.server.backend, timeout=6)
        try:
            upstream.request(self.command, self.path, body, dict(self.headers))
            result = upstream.getresponse()
            if getattr(self.server,"drop_next_reply",False):
                self.server.drop_next_reply = False
                result.read()
                assert result.status == 200
                self.close_connection = True
                return
            self.send_response(result.status)
            for key, value in result.getheaders():
                if key.lower() not in ("connection", "transfer-encoding"):
                    self.send_header(key, value)
            self.end_headers()
            self.wfile.write(result.read())
        finally:
            upstream.close()

    do_POST = do_GET


@contextmanager
def backend(directory):
    suite.base = f"https://127.0.0.1:{proxy.server_port}"
    with subprocess.Popen(
        ["../../target/debug/stage-selfhost"], stdout=subprocess.PIPE, text=True,
        env=dict(os.environ, STAGE_PUBLIC_ORIGIN=suite.base, STAGE_BIND="127.0.0.1",
                 STAGE_DATA=directory, STAGE_PORT="0")
    ) as process:
        try:
            proxy.backend = process.stdout.readline().strip().split("/")[2]
            suite.admin = (Path(directory) / "admin.token").read_text()
            conn = http.client.HTTPConnection(proxy.backend, timeout=3)
            conn.request("GET", "/", headers={"Host": "other.invalid"})
            assert conn.getresponse().status == 403
            conn.close()
            yield
        finally:
            process.kill()


@contextmanager
def container(directory):
    suite.base = f"https://127.0.0.1:{proxy.server_port}"
    docker = ["sudo", "-n", "docker"]
    cid = subprocess.check_output(docker + [
        "run", "--pull=never", "-d", "--read-only", "--cap-drop=ALL",
        "--user", f"{os.getuid()}:{os.getgid()}",
        "-e", "STAGE_BIND=0.0.0.0", "-e", f"STAGE_PUBLIC_ORIGIN={suite.base}",
        "-v", f"{directory}:/data", "-p", "127.0.0.1::18871",
        os.environ["STAGE_TEST_IMAGE"]], text=True).strip()
    try:
        proxy.test_cid = cid
        proxy.backend = subprocess.check_output(
            docker + ["port", cid, "18871/tcp"], text=True).strip()
        assert proxy.backend.startswith("127.0.0.1:")
        for _ in range(100):
            try:
                conn = http.client.HTTPConnection(proxy.backend, timeout=1)
                conn.request("GET", "/")
                assert conn.getresponse().status == 403
                conn.close()
                break
            except OSError:
                time.sleep(.1)
        else:
            raise RuntimeError("container did not become ready")
        suite.admin = (Path(directory) / "admin.token").read_text()
        yield
    finally:
        subprocess.run(docker + ["rm", "-f", cid], check=True, stdout=subprocess.DEVNULL)


def run_tls(run):
    global proxy
    with tempfile.TemporaryDirectory() as tmp, http.server.ThreadingHTTPServer(
            ("127.0.0.1", 0), Proxy) as proxy:
        cert, key = (str(Path(tmp) / f) for f in ("cert.pem", "key.pem"))
        subprocess.run(["openssl", "req", "-x509", "-newkey", "rsa:2048", "-nodes",
                        "-days", "1", "-subj", "/CN=localhost", "-addext",
                        "subjectAltName=IP:127.0.0.1", "-keyout", key, "-out", cert],
                       check=True, stderr=subprocess.PIPE)
        tls = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
        tls.load_cert_chain(cert, key)
        proxy.socket = tls.wrap_socket(proxy.socket, server_side=True)
        urllib.request.install_opener(urllib.request.build_opener(
            urllib.request.ProxyHandler({}),
            urllib.request.HTTPSHandler(context=ssl.create_default_context(cafile=cert))))
        threading.Thread(target=proxy.serve_forever, daemon=True).start()
        suite.server = container if "STAGE_TEST_IMAGE" in os.environ else backend
        try:
            data = Path(tmp) / "data"
            data.mkdir(mode=0o700)
            run(str(data))
        finally:
            proxy.shutdown()
        print("PASS local HTTPS, verified certificate and Host filtering")


if __name__ == "__main__":
    run_tls(suite.run)
