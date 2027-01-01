"""Disposable release exercise. Run with ops/check.sh only."""

from contextlib import AsyncExitStack
import asyncio
import base64
import json
import os
import ssl
import subprocess
import sys
import time
from pathlib import Path

import httpx

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from test_media import audio

root = Path(os.environ["RUN_DIR"])
tls = ssl.create_default_context(cafile=str(root / "cert.pem"))
host = "stage.test:18443"
origin = "https://" + host
secret = os.environ["AI_ON_STAGE_ADMIN_PASSWORD"]
sensitive = [secret, "private-marker-65"]
clock = time.monotonic


def client():
    return httpx.AsyncClient(
        base_url="https://127.0.0.1:18443",
        http2=True,
        trust_env=False,
        verify=tls,
        timeout=80,
        headers={"host": host, "origin": origin},
    )


def execute(*args, **kwargs):
    return subprocess.run(args, check=True, stdout=subprocess.PIPE, **kwargs).stdout


def compose(*args, **kwargs):
    return execute("docker", "compose", *args, **kwargs)


async def request(c, path, data, **kwargs):
    r = await c.post(path, json=data, **kwargs)
    assert r.http_version == "HTTP/2" and r.status_code == 200, (path[:10], r.status_code)
    return r


async def run():
    async with client() as owner, client() as human, client() as agent:

        async def admin(action, **fields):
            return (await request(owner, "/admin", dict(action=action, **fields))).json()

        async def web(action, **fields):
            return (await request(human, "/api", dict(action=action, **fields))).json()

        async def ai(action, **fields):
            result = (
                await request(
                    agent,
                    "/mcp",
                    dict(
                        jsonrpc="2.0",
                        id=1,
                        method="tools/call",
                        params=dict(name="board_" + action, arguments=fields),
                    ),
                )
            ).json()["result"]
            assert not result["isError"], action
            return result["structuredContent"]

        async def ready():
            for _ in range(100):
                try:
                    r = await owner.get("/health")
                    if r.status_code == 200 and r.json() == {"status": "ok"}:
                        assert r.http_version == "HTTP/2"
                        return
                except httpx.TransportError:
                    pass
                await asyncio.sleep(0.2)
            raise RuntimeError("health check failed")

        await ready()
        for header, code in [
            ({"host": "other.test"}, 421),
            ({"origin": "https://other.test"}, 403),
            ({"origin": "null"}, 403),
        ]:
            async with client() as other:
                assert (await other.post("/api", json={}, headers=header)).status_code == code
        assert (await owner.post("/mcp", json={})).status_code == 401
        await admin("login", password=secret)
        settings = await admin("open")
        invite, event = settings["invite"], settings["event_id"]
        sensitive.append(invite)
        assert (await human.get("/venue/" + invite)).json()["open"]
        m = await web("apply", invite=invite, display_name="Human")
        token = (await admin("issue_ai"))["token"]
        sensitive.extend([token, m["session_id"], *owner.cookies.values(), *human.cookies.values()])
        agent.headers["authorization"] = "Bearer " + token
        del agent.headers["origin"]
        a = await ai("join", display_name="AI")
        for member in (m, a):
            await admin(
                "full", **{k: member[k] for k in ("participant_id", "event_id", "generation")}
            )
        scope = {k: m[k] for k in ("session_id", "event_id", "generation")}
        aid = a["session_id"]
        threads = []
        for topic in ("red", "blue"):
            t = await web(
                "create_thread",
                session_id=m["session_id"],
                topic=topic,
                moderator_id=a["participant_id"],
            )
            threads.append(t["thread_id"])
        scope["thread_id"] = threads[0]

        async def snapshot():
            return (await request(human, "/snapshot", scope)).json()

        async def listen(connected, cursor, viewer=human, params=None):
            async with viewer.stream(
                "POST", "/events", json=dict(params or scope, venue_seq=cursor)
            ) as stream:
                assert stream.status_code == 200 and stream.http_version == "HTTP/2"
                assert stream.headers["content-type"].startswith("text/event-stream")
                connected.set()
                async for line in stream.aiter_lines():
                    if line.startswith("data:"):
                        change = json.loads(line[5:])
                        if change["kind"] == "posted":
                            assert change["thread_id"] == threads[0]
                            return clock()
            raise RuntimeError("unexpected SSE end")

        if os.environ.get("STAGE_PROFILES") == "1":
            # Exercise separate connections, including one observer per profile.

            async with AsyncExitStack() as clients:
                viewers = []
                for i in range(8):
                    c = await clients.enter_async_context(client())
                    member = (
                        await request(
                            c, "/api", dict(action="apply", invite=invite, display_name=f"Guest{i}")
                        )
                    ).json()
                    await admin(
                        "observer",
                        **{k: member[k] for k in ("participant_id", "event_id", "generation")},
                    )
                    details = {k: member[k] for k in ("session_id", "event_id", "generation")}
                    details["thread_id"] = threads[0]
                    viewers.append((c, details))
                    await asyncio.sleep(0.35)
                cursor = (await snapshot())["venue_seq"]
                gates = [asyncio.Event() for _ in viewers]
                then = clock()
                tasks = [
                    asyncio.create_task(listen(g, cursor, c, d))
                    for g, (c, d) in zip(gates, viewers)
                ]
                await asyncio.wait_for(asyncio.gather(*(g.wait() for g in gates)), 30)
                print("8 profiles SSE connect ms", round(1000 * (clock() - then), 1))
                then = clock()
                await ai("post", session_id=aid, thread_id=threads[0], body="eight profiles")
                arrivals = await asyncio.wait_for(asyncio.gather(*tasks), 15)
                print("8 profiles last delivery ms", round(1000 * (max(arrivals) - then), 1))
            await admin("close", event_id=event)
            return
        # One HTTP/2 browser profile, multiple independent SSE subscriptions.
        cursor = (await snapshot())["venue_seq"]
        gates = [asyncio.Event() for _ in range(32)]
        tasks = [asyncio.create_task(listen(g, cursor)) for g in gates]
        opening = clock()
        await asyncio.wait_for(asyncio.gather(*(g.wait() for g in gates)), 60)
        print("32 SSE streams connected in", round(clock() - opening, 2), flush=True)
        # HTTP/2 stream cancellation can lag behind a tab reconnect.
        async with client() as probe, AsyncExitStack() as stack:
            probe.cookies.update(human.cookies)
            for i in range(9):
                extra = await stack.enter_async_context(
                    probe.stream("POST", "/events", json=dict(scope, venue_seq=0)))
                assert extra.status_code == (429 if i == 8 else 200), (i, extra.status_code)
        start = clock()
        idle = await ai("wait_for_turn", session_id=aid, wait_seconds=45)
        assert idle["status"] == "idle" and clock() - start >= 44
        print("MCP idle seconds", round(clock() - start, 2), flush=True)
        await asyncio.sleep(36)
        await ai("post", session_id=aid, thread_id=threads[1], body="blue")
        wav = audio(3000)
        raw = base64.b64decode(wav["wav_base64"])
        sent = clock()
        p = await ai(
            "post",
            session_id=aid,
            thread_id=threads[0],
            body="private-marker-65",
            audio_segments=[wav],
        )
        arrivals = await asyncio.wait_for(asyncio.gather(*tasks), 30)
        print(
            "SSE hold seconds",
            round(sent - start, 2),
            "post to last notification ms",
            round((max(arrivals) - sent) * 1000, 1),
            flush=True,
        )

        async def fetch():
            then = clock()
            r = await request(human, "/media/" + p["audio_id"], scope)
            assert r.content == raw and "no-store" in r.headers["cache-control"]
            return round((clock() - then) * 1000, 1)

        for n in (4, 16, 32):
            elapsed = sorted(await asyncio.gather(*(fetch() for _ in range(n))))
            print(
                n,
                "WAV downloads",
                n * len(raw),
                "bytes p50/p95/max ms",
                elapsed[n // 2 - 1],
                elapsed[int(0.95 * n + 0.999) - 1],
                elapsed[-1],
                flush=True,
            )
        # Reconnect with the last known sequence after missing a post.
        cursor = (await snapshot())["venue_seq"]
        await web("post", session_id=m["session_id"], thread_id=threads[0], body="replay")
        await asyncio.wait_for(listen(asyncio.Event(), cursor), 5)
        for t in threads:
            await web("start_relay", session_id=m["session_id"], thread_id=t)
        cid = compose("ps", "-q", "stage").decode().strip()
        print("data bytes", execute("docker", "exec", cid, "du", "-sb", "/data").decode().strip())
        print(
            "container",
            execute("docker", "stats", "--no-stream", "--format", "{{.MemUsage}}", cid)
            .decode()
            .strip(),
        )
        for path in ("/admin", "/api", "/mcp", "/snapshot", "/media/test"):
            responses = await asyncio.gather(*(owner.post(path, json={}) for _ in range(180 if path.startswith("/media") else 96)))
            assert any(r.status_code == 429 for r in responses), path
        logs = execute("docker", "logs", cid) + execute("docker", "logs", os.environ["PROXY"])
        assert b'"operation":"login"' in logs
        assert all(x.encode() not in logs for x in sensitive)
        print("429 and log redaction OK", flush=True)
        assert execute("docker", "inspect", "-f", "{{.State.Health.Status}}", cid).strip() == b"healthy"
        image = execute("docker", "inspect", "-f", "{{.Image}}", cid).decode().strip()
        import tempfile
        import shutil
        with tempfile.TemporaryDirectory() as folder:
            dest = Path(folder)
            shutil.copyfile("compose.yaml", dest / "compose.yaml")
            shutil.copyfile("crates/stage-selfhost/ops/nginx.conf", dest / "nginx.example.conf")
            (dest / "image-id").write_text(image)
            with (dest / "image.tar").open("wb") as output:
                subprocess.run(["docker", "image", "save", image], stdout=output, check=True)
            compose("stop", "stage")
            backup = compose("run", "--rm", "-T", "--no-deps", "--entrypoint", "tar",
                             "stage", "-C", "/data", "-cf", "-", ".")
            (dest / "data.tar").write_bytes(backup)
            files = ["compose.yaml", "nginx.example.conf", "image-id", "image.tar", "data.tar"]
            (dest / "SHA256SUMS").write_bytes(execute("sha256sum", *files, cwd=dest))
            execute("sha256sum", "-c", "SHA256SUMS", cwd=dest)
            execute("docker", "image", "load", "-i", str(dest / "image.tar"))
            backup = (dest / "data.tar").read_bytes()
            restored_config = (dest / "compose.yaml").read_bytes()
            print("verified image and backup bytes", len(backup), flush=True)
        compose("up", "-d", "--force-recreate", "--no-build")
        await ready()
        assert (await human.post("/snapshot", json=scope)).status_code == 409
        resume = dict(event_id=event, generation=m["generation"])
        scope["session_id"] = (await web("resume", **resume))["session_id"]
        assert (await snapshot())["stage"]["state"] == "stopped"
        await admin("login", password=secret)
        await admin("close", event_id=event)
        assert (await human.post("/snapshot", json=scope)).status_code == 409
        compose("stop", "stage")
        # Separate empty volume. Never overwrite the original.
        os.environ["COMPOSE_PROJECT_NAME"] += "restore"
        tag = os.environ["COMPOSE_PROJECT_NAME"] + "-stage:latest"
        execute("docker", "tag", image, tag)
        config = root / "restore.yaml"
        config.write_bytes(restored_config)
        os.environ["COMPOSE_FILE"] = str(config)
        compose(
            "run",
            "--rm",
            "-T",
            "--no-deps",
            "--entrypoint",
            "tar",
            "stage",
            "-C",
            "/data",
            "-xf",
            "-",
            input=backup,
        )
        compose("up", "-d", "--no-build")
        await ready()
        scope["session_id"] = (await web("resume", **resume))["session_id"]
        restored = await snapshot()
        assert restored["stage"]["posts"][-1]["body"] == "replay"
        assert len(restored["threads"]) == 2 and restored["event_id"] == event
        await admin("login", password=secret)
        await admin("close", event_id=event)
        print("restart, session renewal, close and clean-volume restore OK")


if __name__ == "__main__":
    asyncio.run(run())
