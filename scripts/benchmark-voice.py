"""Linux, ffmpeg + libopus. Measure full converter process, including startup."""
import io
import random
import resource
import statistics
import subprocess
import time
import wave
from array import array

rng = random.Random(63)
for seconds in (1, 5, 15):
    buf = io.BytesIO()
    samples = array("h", (rng.randint(-5000, 5000) if i % 12000 < 9000 else 0
                           for i in range(24000 * seconds)))
    with wave.open(buf, "wb") as f:
        f.setparams((1, 2, 24000, 0, "NONE", ""))
        f.writeframes(samples.tobytes())
    raw = buf.getvalue()
    timings, cpu = [], []
    for _ in range(7):
        prev = resource.getrusage(resource.RUSAGE_CHILDREN)
        start = time.perf_counter()
        result = subprocess.run(["ffmpeg", "-loglevel", "error", "-i", "pipe:0",
                                 "-c:a", "libopus", "-application", "voip",
                                 "-b:a", "32k", "-f", "opus", "pipe:1"],
                                input=raw, stdout=subprocess.PIPE, check=True)
        timings.append((time.perf_counter() - start) * 1000)
        now = resource.getrusage(resource.RUSAGE_CHILDREN)
        cpu.append((now.ru_utime + now.ru_stime - prev.ru_utime - prev.ru_stime) * 1000)
    print(seconds, len(raw), len(result.stdout), round(statistics.median(timings), 2),
          round(statistics.median(cpu), 2))
