"""Short lived test fixture. Publish ONLY POST /mcp via a Quick Tunnel or existing Named Tunnel."""
import http.client, http.server, json, os, re, subprocess, threading, time, tempfile
from pathlib import Path
from urllib.parse import urlsplit

class OnlyMCP(http.server.BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass
    def do_GET(self):
        self.send_error(405 if self.path == "/mcp" else 404)
    def do_POST(self):
        if self.path != "/mcp":
            return self.send_error(404)
        if not self.server.backend or self.headers.get("Host") != self.server.host:
            return self.send_error(403)
        n = self.headers.get("Content-Length","")
        if not n.isdecimal() or len(n)>5 or int(n)>65536 or "Transfer-Encoding" in self.headers:
            return self.send_error(413)
        headers = {k:self.headers[k] for k in ("Host","Authorization","Origin","Content-Type","Accept") if k in self.headers}
        upstream = http.client.HTTPConnection(self.server.backend, timeout=60)
        try:
            upstream.request("POST", "/mcp", self.rfile.read(int(n)), headers)
            res = upstream.getresponse()
            data = res.read()
            self.send_response(res.status)
            self.send_header("Content-Type", res.getheader("Content-Type","application/json"))
            self.send_header("Cache-Control","no-store")
            self.send_header("Content-Length",str(len(data)))
            self.end_headers()
            self.wfile.write(data)
        finally:
            upstream.close()

def docker(*args):
    return subprocess.check_output(["sudo","-n","docker",*args],text=True).strip()

def admin(path, action="list", slot="ai-1", rev=0):
    origin,backend = (path/"endpoint").read_text().split()
    headers = {"Host":urlsplit(origin).netloc, "Origin":origin, "X-Stage-CSRF":"1",
               "Authorization":"Bearer "+(path/"data/admin.token").read_text(),"Content-Type":"application/json"}
    c=http.client.HTTPConnection(backend,timeout=5)
    c.request("POST","/api",json.dumps(dict(action=action,slot=slot,revision=rev)),headers)
    r=c.getresponse()
    assert r.status==200,r.status
    return json.load(r)

def named_origin():
    import urllib.request as req
    with req.urlopen("http://127.0.0.1:20241/config", timeout=3) as response:
        routes=json.load(response)["config"]["ingress"]
    hosts=[r.get("hostname","") for r in routes if r.get("service")=="http://127.0.0.1:18872" and r.get("path")=="^/mcp$"]
    if len(hosts)!=1 or not re.fullmatch(r"[a-zA-Z0-9.-]+",hosts[0]):
        raise RuntimeError("Expected one named tunnel route for ^/mcp$ on port 18872")
    return "https://"+hosts[0]


def run(named=False):
    origin=named_origin() if named else None
    os.umask(0o077)
    with tempfile.TemporaryDirectory(dir="../../target/p8") as tmp, http.server.ThreadingHTTPServer(("127.0.0.1",18872 if named else 0),OnlyMCP) as proxy:
        path=Path(tmp).resolve()
        proxy.backend=None
        threading.Thread(target=proxy.serve_forever,daemon=True).start()
        proc=None if named else subprocess.Popen(["../../target/p8/cloudflared","tunnel","--no-autoupdate","--protocol","http2","--url",f"http://127.0.0.1:{proxy.server_port}"],stderr=subprocess.PIPE,stdout=subprocess.DEVNULL,text=True)
        cid=None
        try:
            if proc:
                for line in proc.stderr:
                    if "trycloudflare.com" in line: print(line[:180],flush=True)
                    match=re.search(r"https://[a-z0-9-]+\.trycloudflare\.com",line)
                    if match:
                        origin=match.group()
                        break
                    if "ERR" in line:
                        print(line[:280],flush=True)
                else:
                    raise RuntimeError("no public origin")
                threading.Thread(target=lambda: [print(l[:160], flush=True) for l in proc.stderr if "ERR" in l],daemon=True).start()
            (path/"data").mkdir()
            cid=docker("run","--detach","--read-only","--cap-drop=ALL","--user",f"{os.getuid()}:{os.getgid()}","-e","STAGE_BIND=0.0.0.0","-e","STAGE_PUBLIC_ORIGIN="+origin,"-v",f"{path}/data:/data","-p","127.0.0.1::18871","stage28poc-stage")
            backend=docker("port",cid,"18871/tcp")
            proxy.host=urlsplit(origin).netloc
            (path/"endpoint").write_text(origin+" "+backend)
            for _ in range(100):
                if (path/"data/admin.token").exists(): break
                time.sleep(.1)
            for slot in ("ai-1","ai-2"):
                (path/slot).write_text(admin(path,"issue",slot)["token"])
            proxy.backend=backend
            print("READY",origin,path.name,flush=True)
            for _ in range(900):
                if (proc and proc.poll() is not None) or (path/"stop").exists(): break
                time.sleep(1)
        finally:
            proxy.backend=None
            if proc: proc.terminate()
            if cid: docker("rm","-f",cid)
            if proc: proc.wait(timeout=10)

if __name__=="__main__":
    import argparse
    parser=argparse.ArgumentParser()
    parser.add_argument("--named", action="store_true")
    run(parser.parse_args().named)
