#!/usr/bin/env python3
"""CLI bridge for converting a YouTube URL to .calf (and optional .mp3) from the desktop player."""

import argparse
import json
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
from server import convert_youtube_to_calf, load_config


def main() -> int:
    parser = argparse.ArgumentParser(description="Convert YouTube URL to .calf")
    parser.add_argument("--url", required=True, help="YouTube URL")
    parser.add_argument("--profile", default="balanced", choices=["ultra", "balanced", "studio"])
    parser.add_argument("--output-dir", default="", help="Destination folder")
    parser.add_argument("--also-mp3", action="store_true", help="Also save 128k MP3 alongside .calf")
    args = parser.parse_args()

    out_dir = args.output_dir.strip() or load_config()["output_dir"]
    try:
        result = convert_youtube_to_calf(args.url.strip(), args.profile, out_dir, also_mp3=args.also_mp3)
        print(json.dumps({"ok": True, "result": result}), flush=True)
        return 0
    except Exception as exc:
        print(json.dumps({"ok": False, "error": str(exc)}), flush=True)
        return 1


if __name__ == "__main__":
    raise SystemExit(main())
