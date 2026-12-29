#!/usr/bin/env python3
"""Advisory file-based radio lock helper for CQ hardware access.

Uses ``fcntl.flock`` to serialize updates to a single JSON metadata file
(default: ``~/.local/state/cq/radio.lock``) so multiple agents or scripts can
coordinate access to the SDR hardware without racing.

Exit codes:
  0  Success / lock free / no reservation conflict
  1  Lock conflict (held by another active owner) or runtime error
  2  Reservation window conflict (or CLI usage error from argparse)
"""

from __future__ import annotations

import argparse
import fcntl
import json
import os
import sys
from contextlib import contextmanager
from datetime import datetime, timedelta, timezone
from pathlib import Path
from typing import Any, Iterator

DEFAULT_LOCK_PATH = Path("~/.local/state/cq/radio.lock")
DEFAULT_TTL_SECONDS = 3600
DEFAULT_RESTORE_HINT = "Restore previous radio service state (e.g. cq-rtl-tcp / cq-sentinel-serve)."

EXIT_OK = 0
EXIT_LOCK_CONFLICT = 1
EXIT_RESERVATION_CONFLICT = 2


def parse_iso8601(value: str) -> datetime:
    """Parse an ISO-8601 timestamp into a timezone-aware UTC datetime."""
    text = value.strip()
    if text.endswith("Z"):
        text = text[:-1] + "+00:00"
    dt = datetime.fromisoformat(text)
    if dt.tzinfo is None:
        dt = dt.replace(tzinfo=timezone.utc)
    return dt.astimezone(timezone.utc)


def format_iso8601(dt: datetime) -> str:
    """Format a datetime as an ISO-8601 UTC string."""
    return dt.astimezone(timezone.utc).isoformat(timespec="seconds")


def resolve_now(now_arg: str | None) -> datetime:
    if now_arg:
        return parse_iso8601(now_arg)
    return datetime.now(timezone.utc)


def load_reservations(spec: str | None) -> list[dict[str, Any]]:
    """Load reservations from either a JSON file path or an inline JSON string."""
    if not spec:
        return []
    raw: str
    candidate = Path(spec).expanduser()
    if candidate.is_file():
        raw = candidate.read_text(encoding="utf-8")
    else:
        raw = spec
    data = json.loads(raw)
    if not isinstance(data, list):
        raise ValueError("Reservations JSON must be a list of objects.")
    parsed: list[dict[str, Any]] = []
    for idx, entry in enumerate(data):
        if not isinstance(entry, dict):
            raise ValueError(f"Reservation entry #{idx} must be an object.")
        if "start" not in entry or "end" not in entry:
            raise ValueError(f"Reservation entry #{idx} must include 'start' and 'end'.")
        start = parse_iso8601(str(entry["start"]))
        end = parse_iso8601(str(entry["end"]))
        if end <= start:
            raise ValueError(f"Reservation entry #{idx} has end <= start.")
        parsed.append(
            {
                "start": format_iso8601(start),
                "end": format_iso8601(end),
                "label": str(entry.get("label", "unnamed reservation")),
                "_start_dt": start,
                "_end_dt": end,
            }
        )
    return parsed


def find_active_reservation(
    reservations: list[dict[str, Any]], now: datetime
) -> dict[str, Any] | None:
    """Return the first reservation where start <= now < end, or None."""
    for entry in reservations:
        if entry["_start_dt"] <= now < entry["_end_dt"]:
            return {
                "start": entry["start"],
                "end": entry["end"],
                "label": entry["label"],
            }
    return None


@contextmanager
def flock_file(lock_path: Path, *, create: bool, shared: bool = False) -> Iterator[Any | None]:
    """Acquire an OS advisory flock on ``lock_path`` without ever unlinking it."""
    if not lock_path.exists():
        if not create:
            yield None
            return
        lock_path.parent.mkdir(parents=True, exist_ok=True)
    mode = "r" if shared else "a+"
    with open(lock_path, mode, encoding="utf-8") as fh:
        lock_type = fcntl.LOCK_SH if shared else fcntl.LOCK_EX
        fcntl.flock(fh.fileno(), lock_type)
        try:
            fh.seek(0)
            yield fh
        finally:
            fcntl.flock(fh.fileno(), fcntl.LOCK_UN)


def read_metadata(fh: Any | None) -> dict[str, Any] | None:
    if fh is None:
        return None
    fh.seek(0)
    raw = fh.read().strip()
    if not raw:
        return None
    try:
        data = json.loads(raw)
    except json.JSONDecodeError:
        return {"corrupt": True, "raw": raw}
    return data if isinstance(data, dict) else {"corrupt": True, "raw": raw}


def write_metadata(fh: Any, data: dict[str, Any] | None) -> None:
    fh.seek(0)
    fh.truncate(0)
    if data is not None:
        fh.write(json.dumps(data, indent=2, sort_keys=True) + "\n")
    fh.flush()
    os.fsync(fh.fileno())


def is_expired(meta: dict[str, Any], now: datetime) -> bool:
    if meta.get("corrupt"):
        return True
    expires_raw = meta.get("expires_at")
    if not expires_raw:
        return False
    return now >= parse_iso8601(str(expires_raw))


def emit(payload: dict[str, Any], human: str, as_json: bool) -> None:
    if as_json:
        print(json.dumps(payload, indent=2, sort_keys=True))
    else:
        print(human)


def cmd_status(args: argparse.Namespace) -> int:
    lock_path = Path(args.lock_path).expanduser()
    now = resolve_now(args.now)
    reservations = load_reservations(args.reservations)
    active_res = find_active_reservation(reservations, now)

    with flock_file(lock_path, create=False, shared=True) as fh:
        meta = read_metadata(fh)

    if meta is None:
        state = "free"
        human = f"Radio lock is FREE ({lock_path})."
    elif meta.get("corrupt"):
        state = "expired"
        human = f"Radio lock metadata is CORRUPT/STALE ({lock_path})."
    elif is_expired(meta, now):
        state = "expired"
        human = (
            f"Radio lock is EXPIRED (former owner={meta.get('owner')}, "
            f"expired_at={meta.get('expires_at')}, path={lock_path})."
        )
    else:
        state = "locked"
        human = (
            f"Radio lock is HELD by owner={meta.get('owner')} "
            f"purpose={meta.get('purpose')!r} "
            f"acquired_at={meta.get('acquired_at')} "
            f"expires_at={meta.get('expires_at')} ({lock_path})."
        )

    if active_res:
        human += (
            f" Active reservation: {active_res['label']!r} "
            f"({active_res['start']} .. {active_res['end']})."
        )

    payload = {
        "state": state,
        "lock_path": str(lock_path),
        "now": format_iso8601(now),
        "lock": None if meta is None else meta,
        "active_reservation": active_res,
    }
    emit(payload, human, args.json)
    return EXIT_OK


def cmd_check(args: argparse.Namespace) -> int:
    now = resolve_now(args.now)
    reservations = load_reservations(args.reservations)
    active_res = find_active_reservation(reservations, now)

    if active_res:
        msg = (
            f"RESERVATION CONFLICT: {active_res['label']!r} is active "
            f"({active_res['start']} .. {active_res['end']}) at {format_iso8601(now)}."
        )
        emit(
            {"ok": False, "now": format_iso8601(now), "active_reservation": active_res},
            msg,
            args.json,
        )
        return EXIT_RESERVATION_CONFLICT

    msg = f"CLEAR: no active reservation at {format_iso8601(now)}."
    emit(
        {"ok": True, "now": format_iso8601(now), "active_reservation": None},
        msg,
        args.json,
    )
    return EXIT_OK


def cmd_acquire(args: argparse.Namespace) -> int:
    if args.ttl < 0:
        print("Error: --ttl must be >= 0.", file=sys.stderr)
        return EXIT_LOCK_CONFLICT

    lock_path = Path(args.lock_path).expanduser()
    now = resolve_now(args.now)
    reservations = load_reservations(args.reservations)
    active_res = find_active_reservation(reservations, now)

    if active_res:
        msg = (
            f"Refusing lock acquire for owner={args.owner!r}: active reservation "
            f"{active_res['label']!r} ({active_res['start']} .. {active_res['end']}) "
            f"at {format_iso8601(now)}."
        )
        emit(
            {
                "acquired": False,
                "reason": "reservation_conflict",
                "active_reservation": active_res,
                "now": format_iso8601(now),
            },
            msg,
            args.json,
        )
        return EXIT_RESERVATION_CONFLICT

    with flock_file(lock_path, create=True, shared=False) as fh:
        assert fh is not None
        existing = read_metadata(fh)
        took_over_expired = False
        refreshed = False

        if existing is not None:
            if is_expired(existing, now):
                took_over_expired = True
            elif existing.get("owner") == args.owner:
                refreshed = True
            else:
                msg = (
                    f"Refusing lock acquire for owner={args.owner!r}: "
                    f"already held by owner={existing.get('owner')!r} "
                    f"purpose={existing.get('purpose')!r} "
                    f"expires_at={existing.get('expires_at')}."
                )
                emit(
                    {
                        "acquired": False,
                        "reason": "lock_held",
                        "lock": existing,
                        "now": format_iso8601(now),
                    },
                    msg,
                    args.json,
                )
                return EXIT_LOCK_CONFLICT

        expires_at = (
            format_iso8601(now + timedelta(seconds=args.ttl)) if args.ttl > 0 else None
        )
        new_meta: dict[str, Any] = {
            "owner": args.owner,
            "purpose": args.purpose,
            "acquired_at": format_iso8601(now),
            "expires_at": expires_at,
            "restore_hint": args.restore_hint,
        }
        write_metadata(fh, new_meta)

    if refreshed:
        note = "refreshed"
    elif took_over_expired:
        note = "acquired (took over expired lock)"
    else:
        note = "acquired"

    msg = (
        f"Radio lock {note} by owner={args.owner!r} "
        f"purpose={args.purpose!r} expires_at={expires_at} ({lock_path})."
    )
    emit(
        {
            "acquired": True,
            "refreshed": refreshed,
            "took_over_expired": took_over_expired,
            "lock_path": str(lock_path),
            "lock": new_meta,
        },
        msg,
        args.json,
    )
    return EXIT_OK


def cmd_release(args: argparse.Namespace) -> int:
    lock_path = Path(args.lock_path).expanduser()
    now = resolve_now(args.now)

    with flock_file(lock_path, create=False, shared=False) as fh:
        existing = read_metadata(fh)
        if existing is None:
            msg = f"Radio lock is already FREE ({lock_path})."
            emit({"released": True, "was_locked": False, "lock_path": str(lock_path)}, msg, args.json)
            return EXIT_OK

        expired = is_expired(existing, now)
        if not expired and not args.force and existing.get("owner") != args.owner:
            msg = (
                f"Refusing lock release for owner={args.owner!r}: "
                f"held by owner={existing.get('owner')!r} "
                f"expires_at={existing.get('expires_at')}."
            )
            emit(
                {
                    "released": False,
                    "reason": "owner_mismatch",
                    "lock": existing,
                    "now": format_iso8601(now),
                },
                msg,
                args.json,
            )
            return EXIT_LOCK_CONFLICT

        assert fh is not None
        write_metadata(fh, None)

    msg = f"Radio lock released by owner={args.owner!r} ({lock_path})."
    emit(
        {
            "released": True,
            "was_locked": True,
            "lock_path": str(lock_path),
            "previous_lock": existing,
        },
        msg,
        args.json,
    )
    return EXIT_OK


def add_common_args(parser: argparse.ArgumentParser) -> None:
    parser.add_argument(
        "--lock-path",
        default=str(DEFAULT_LOCK_PATH),
        help=f"Path to advisory lock file (default: {DEFAULT_LOCK_PATH}).",
    )
    parser.add_argument(
        "--now",
        default=None,
        help="Override current UTC time with an ISO-8601 timestamp (for deterministic tests).",
    )
    parser.add_argument(
        "--json",
        action="store_true",
        help="Emit machine-readable JSON output.",
    )


def build_parser() -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(
        description="Advisory file-based radio lock helper for CQ hardware access."
    )
    sub = parser.add_subparsers(dest="command", required=True)

    p_status = sub.add_parser("status", help="Show current radio lock status.")
    add_common_args(p_status)
    p_status.add_argument(
        "--reservations",
        default=None,
        help="Optional reservations JSON string or path to a JSON file.",
    )
    p_status.set_defaults(func=cmd_status)

    p_acquire = sub.add_parser("acquire", help="Acquire (or refresh) the radio lock.")
    add_common_args(p_acquire)
    p_acquire.add_argument("--owner", required=True, help="Logical owner identifier.")
    p_acquire.add_argument("--purpose", required=True, help="Reason for holding the radio.")
    p_acquire.add_argument(
        "--ttl",
        type=int,
        default=DEFAULT_TTL_SECONDS,
        help=f"Lock TTL in seconds; 0 means no expiration (default: {DEFAULT_TTL_SECONDS}).",
    )
    p_acquire.add_argument(
        "--restore-hint",
        default=DEFAULT_RESTORE_HINT,
        help="Hint describing how to restore the radio when finished.",
    )
    p_acquire.add_argument(
        "--reservations",
        default=None,
        help="Optional reservations JSON string or path to a JSON file.",
    )
    p_acquire.set_defaults(func=cmd_acquire)

    p_release = sub.add_parser("release", help="Release the radio lock.")
    add_common_args(p_release)
    p_release.add_argument("--owner", required=True, help="Logical owner releasing the lock.")
    p_release.add_argument(
        "--force",
        action="store_true",
        help="Force release even if held by a different active owner.",
    )
    p_release.set_defaults(func=cmd_release)

    p_check = sub.add_parser("check", help="Check whether a reservation window is active.")
    add_common_args(p_check)
    p_check.add_argument(
        "--reservations",
        required=True,
        help="Reservations JSON string or path to a JSON file.",
    )
    p_check.set_defaults(func=cmd_check)

    return parser


def main(argv: list[str] | None = None) -> int:
    parser = build_parser()
    args = parser.parse_args(argv)
    try:
        return int(args.func(args))
    except (ValueError, json.JSONDecodeError, OSError) as exc:
        print(f"Error: {exc}", file=sys.stderr)
        return EXIT_LOCK_CONFLICT


if __name__ == "__main__":
    sys.exit(main())
