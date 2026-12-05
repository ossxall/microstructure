#!/usr/bin/env python3
"""Inicia el feed compartido y los dashboards 3D registrados."""

import argparse
import json
import os
import subprocess
import sys
import time
from pathlib import Path
from urllib.error import URLError
from urllib.request import urlopen


DIRECTORY = Path(__file__).resolve().parent
FEED_SCRIPT = DIRECTORY / "feed.py"
MODELS = (
    ("Precio barato 3D", DIRECTORY / "cheap" / "cheap.py", "cheap_port"),
    ("Momentum Clock (MC)", DIRECTORY / "mc" / "mc.py", "mc_port"),
    ("Volume Profile 3D", DIRECTORY / "vp" / "volume_profile.py", "vp_port"),
    (
        "Absorción 3D",
        DIRECTORY / "absorption" / "absorption_3d.py",
        "absorption_port",
    ),
)


def wait_for_feed(process, feed_url):
    health_url = f"{feed_url}/health"
    deadline = time.monotonic() + 30
    while time.monotonic() < deadline:
        if process.poll() is not None:
            raise SystemExit(process.returncode)
        try:
            with urlopen(health_url, timeout=1) as response:
                if response.status == 200:
                    health = json.loads(response.read())
                    status = health.get("data", {}).get("status", "")
                    if status.startswith("error:"):
                        raise RuntimeError(status)
                    return
        except (OSError, URLError):
            time.sleep(0.25)
    raise RuntimeError(f"El feed compartido no inició en {health_url}")


def stop_processes(processes):
    for _, process in processes:
        if process.poll() is None:
            process.terminate()
    for _, process in processes:
        try:
            process.wait(timeout=5)
        except subprocess.TimeoutExpired:
            process.kill()
            process.wait()


def main():
    parser = argparse.ArgumentParser(
        description="Levanta una única entrada de Bars y los dashboards 3D."
    )
    parser.add_argument("--source", default="binance", help="fuente de mercado")
    parser.add_argument("--symbol", default="BTCUSDT", help="símbolo de mercado")
    parser.add_argument(
        "--server-url",
        default=os.getenv("MARKET_SERVER_URL", "http://127.0.0.1:3001"),
        help="URL base de /server",
    )
    parser.add_argument("--feed-port", type=int, default=8059)
    parser.add_argument("--vp-port", type=int, default=8050)
    parser.add_argument("--cheap-port", type=int, default=8052)
    parser.add_argument("--mc-port", type=int, default=8053)
    parser.add_argument("--footprint-port", type=int, default=8054)
    parser.add_argument("--absorption-port", type=int, default=8051)
    args = parser.parse_args()

    ports = [
        args.feed_port,
        args.vp_port,
        args.cheap_port,
        args.mc_port,
        args.footprint_port,
        args.absorption_port,
    ]
    if any(not 1 <= port <= 65535 for port in ports):
        parser.error("los puertos deben estar entre 1 y 65535")
    if len(set(ports)) != len(ports):
        parser.error("el feed y cada dashboard deben usar puertos distintos")

    processes = []
    feed_url = f"http://127.0.0.1:{args.feed_port}"

    try:
        feed_command = [
            sys.executable,
            str(FEED_SCRIPT),
            "--server-url",
            args.server_url,
            "--source",
            args.source,
            "--symbol",
            args.symbol,
            "--timeframe",
            "5m",
            "--port",
            str(args.feed_port),
        ]
        print(
            f"Feed único {args.source}/{args.symbol} 5m: {feed_url}/bars",
            flush=True,
        )
        feed_process = subprocess.Popen(feed_command, cwd=DIRECTORY)
        processes.append(("Feed Bars", feed_process))
        wait_for_feed(feed_process, feed_url)

        for name, script, port_argument in MODELS:
            if not script.is_file():
                print(f"{name} omitido: no existe {script}", flush=True)
                continue
            port = getattr(args, port_argument)
            print(f"{name}: http://127.0.0.1:{port}", flush=True)
            command = [
                sys.executable,
                str(script),
                "--source",
                args.source,
                "--symbol",
                args.symbol,
                "--feed-url",
                feed_url,
                "--port",
                str(port),
            ]
            process = subprocess.Popen(
                command,
                cwd=DIRECTORY,
            )
            processes.append((name, process))

        while True:
            for name, process in processes:
                status = process.poll()
                if status is not None:
                    print(f"{name} terminó con código {status}", flush=True)
                    raise SystemExit(status)
            time.sleep(0.5)
    except KeyboardInterrupt:
        print("\nCerrando dashboards...", flush=True)
    finally:
        stop_processes(processes)


if __name__ == "__main__":
    main()
