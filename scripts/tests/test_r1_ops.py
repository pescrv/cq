#!/usr/bin/env python3
"""Unit tests for R1 ops helpers: cq_radio_lock.py and deploy_studio.sh."""

from __future__ import annotations

import json
import subprocess
import tempfile
import unittest
from pathlib import Path

SCRIPTS_DIR = Path(__file__).resolve().parent.parent
LOCK_SCRIPT = SCRIPTS_DIR / "cq_radio_lock.py"
DEPLOY_SCRIPT = SCRIPTS_DIR / "deploy_studio.sh"


def run_lock(*args: str) -> subprocess.CompletedProcess[str]:
    return subprocess.run(
        ["python3", str(LOCK_SCRIPT), *args],
        capture_output=True,
        text=True,
        check=False,
    )


class TestRadioLock(unittest.TestCase):
    def setUp(self) -> None:
        self.tmp = tempfile.TemporaryDirectory()
        self.lock_path = str(Path(self.tmp.name) / "state" / "radio.lock")

    def tearDown(self) -> None:
        self.tmp.cleanup()

    def test_status_when_free(self) -> None:
        res = run_lock(
            "status",
            "--lock-path",
            self.lock_path,
            "--now",
            "2026-12-29T12:00:00Z",
            "--json",
        )
        self.assertEqual(res.returncode, 0, res.stderr)
        data = json.loads(res.stdout)
        self.assertEqual(data["state"], "free")
        self.assertIsNone(data["lock"])
        self.assertIsNone(data["active_reservation"])

    def test_acquire_status_release_lifecycle(self) -> None:
        acq = run_lock(
            "acquire",
            "--lock-path",
            self.lock_path,
            "--owner",
            "worker-a",
            "--purpose",
            "verify AIS",
            "--ttl",
            "600",
            "--restore-hint",
            "restart cq-sentinel-serve",
            "--now",
            "2026-12-29T12:00:00Z",
            "--json",
        )
        self.assertEqual(acq.returncode, 0, acq.stderr)
        acq_data = json.loads(acq.stdout)
        self.assertTrue(acq_data["acquired"])
        self.assertEqual(acq_data["lock"]["owner"], "worker-a")
        self.assertEqual(acq_data["lock"]["purpose"], "verify AIS")
        self.assertEqual(acq_data["lock"]["acquired_at"], "2026-12-29T12:00:00+00:00")
        self.assertEqual(acq_data["lock"]["expires_at"], "2026-12-29T12:10:00+00:00")
        self.assertEqual(acq_data["lock"]["restore_hint"], "restart cq-sentinel-serve")

        st = run_lock(
            "status",
            "--lock-path",
            self.lock_path,
            "--now",
            "2026-12-29T12:05:00Z",
            "--json",
        )
        self.assertEqual(st.returncode, 0, st.stderr)
        st_data = json.loads(st.stdout)
        self.assertEqual(st_data["state"], "locked")
        self.assertEqual(st_data["lock"]["owner"], "worker-a")

        rel = run_lock(
            "release",
            "--lock-path",
            self.lock_path,
            "--owner",
            "worker-a",
            "--now",
            "2026-12-29T12:06:00Z",
            "--json",
        )
        self.assertEqual(rel.returncode, 0, rel.stderr)
        rel_data = json.loads(rel.stdout)
        self.assertTrue(rel_data["released"])
        self.assertTrue(rel_data["was_locked"])

        # Releasing again is idempotent.
        rel2 = run_lock(
            "release",
            "--lock-path",
            self.lock_path,
            "--owner",
            "worker-a",
            "--now",
            "2026-12-29T12:06:05Z",
            "--json",
        )
        self.assertEqual(rel2.returncode, 0, rel2.stderr)
        self.assertFalse(json.loads(rel2.stdout)["was_locked"])

        st_after = run_lock(
            "status",
            "--lock-path",
            self.lock_path,
            "--now",
            "2026-12-29T12:07:00Z",
            "--json",
        )
        self.assertEqual(json.loads(st_after.stdout)["state"], "free")

    def test_double_acquire_refused_for_other_owner_and_allowed_for_same_owner(self) -> None:
        acq1 = run_lock(
            "acquire",
            "--lock-path",
            self.lock_path,
            "--owner",
            "worker-a",
            "--purpose",
            "initial",
            "--ttl",
            "600",
            "--now",
            "2026-12-29T12:00:00Z",
            "--json",
        )
        self.assertEqual(acq1.returncode, 0, acq1.stderr)

        # Different owner must be refused.
        acq2 = run_lock(
            "acquire",
            "--lock-path",
            self.lock_path,
            "--owner",
            "worker-b",
            "--purpose",
            "competing",
            "--ttl",
            "600",
            "--now",
            "2026-12-29T12:02:00Z",
            "--json",
        )
        self.assertEqual(acq2.returncode, 1)
        self.assertFalse(json.loads(acq2.stdout)["acquired"])
        self.assertEqual(json.loads(acq2.stdout)["reason"], "lock_held")

        # Different owner cannot release an active lock.
        rel_other = run_lock(
            "release",
            "--lock-path",
            self.lock_path,
            "--owner",
            "worker-b",
            "--now",
            "2026-12-29T12:02:00Z",
            "--json",
        )
        self.assertEqual(rel_other.returncode, 1)
        self.assertFalse(json.loads(rel_other.stdout)["released"])

        # Same owner refreshes idempotently.
        acq_same = run_lock(
            "acquire",
            "--lock-path",
            self.lock_path,
            "--owner",
            "worker-a",
            "--purpose",
            "extended",
            "--ttl",
            "900",
            "--now",
            "2026-12-29T12:03:00Z",
            "--json",
        )
        self.assertEqual(acq_same.returncode, 0, acq_same.stderr)
        data = json.loads(acq_same.stdout)
        self.assertTrue(data["refreshed"])
        self.assertEqual(data["lock"]["purpose"], "extended")
        self.assertEqual(data["lock"]["expires_at"], "2026-12-29T12:18:00+00:00")

    def test_expired_lock_takeover(self) -> None:
        acq1 = run_lock(
            "acquire",
            "--lock-path",
            self.lock_path,
            "--owner",
            "worker-a",
            "--purpose",
            "old run",
            "--ttl",
            "300",
            "--now",
            "2026-12-29T12:00:00Z",
        )
        self.assertEqual(acq1.returncode, 0, acq1.stderr)

        st_exp = run_lock(
            "status",
            "--lock-path",
            self.lock_path,
            "--now",
            "2026-12-29T12:05:00Z",
            "--json",
        )
        self.assertEqual(json.loads(st_exp.stdout)["state"], "expired")

        acq2 = run_lock(
            "acquire",
            "--lock-path",
            self.lock_path,
            "--owner",
            "worker-b",
            "--purpose",
            "new run",
            "--ttl",
            "300",
            "--now",
            "2026-12-29T12:05:00Z",
            "--json",
        )
        self.assertEqual(acq2.returncode, 0, acq2.stderr)
        data = json.loads(acq2.stdout)
        self.assertTrue(data["acquired"])
        self.assertTrue(data["took_over_expired"])
        self.assertEqual(data["lock"]["owner"], "worker-b")

    def test_reservation_conflict_exit_code_2(self) -> None:
        reservations = [
            {
                "start": "2026-12-29T14:17:00Z",
                "end": "2026-12-29T14:34:00Z",
                "label": "Meteor-M2 pass",
            }
        ]
        res_file = Path(self.tmp.name) / "reservations.json"
        res_file.write_text(json.dumps(reservations), encoding="utf-8")

        # Exact start is inside the reservation window.
        chk_start = run_lock(
            "check",
            "--reservations",
            str(res_file),
            "--now",
            "2026-12-29T14:17:00Z",
            "--json",
        )
        self.assertEqual(chk_start.returncode, 2)
        self.assertEqual(
            json.loads(chk_start.stdout)["active_reservation"]["label"],
            "Meteor-M2 pass",
        )

        # Inline JSON string works identically and acquire exits 2.
        acq_conflict = run_lock(
            "acquire",
            "--lock-path",
            self.lock_path,
            "--owner",
            "worker-c",
            "--purpose",
            "should block",
            "--reservations",
            json.dumps(reservations),
            "--now",
            "2026-12-29T14:25:00Z",
        )
        self.assertEqual(acq_conflict.returncode, 2)
        self.assertIn("Meteor-M2 pass", acq_conflict.stdout)
        self.assertFalse(Path(self.lock_path).exists())

        # Exact end is outside the reservation window.
        chk_end = run_lock(
            "check",
            "--reservations",
            str(res_file),
            "--now",
            "2026-12-29T14:34:00Z",
        )
        self.assertEqual(chk_end.returncode, 0, chk_end.stderr)


class TestDeployStudio(unittest.TestCase):
    def test_dry_run_skip_build_does_not_modify_target(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            src = root / "dist"
            dst = root / "target"
            src.mkdir()
            dst.mkdir()
            (src / "index.html").write_text("<html>ok</html>\n", encoding="utf-8")
            (dst / "stale.txt").write_text("keep during dry-run\n", encoding="utf-8")

            res = subprocess.run(
                [
                    "bash",
                    str(DEPLOY_SCRIPT),
                    "--skip-build",
                    "--dry-run",
                    "--source",
                    str(src),
                    "--target",
                    str(dst),
                ],
                capture_output=True,
                text=True,
                check=False,
            )
            self.assertEqual(res.returncode, 0, res.stderr)
            self.assertIn("Dry-run:", res.stdout)
            self.assertFalse((dst / "index.html").exists())
            self.assertTrue((dst / "stale.txt").exists())

    def test_missing_index_html_fails(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            src = root / "dist"
            dst = root / "target"
            src.mkdir()
            dst.mkdir()

            res = subprocess.run(
                [
                    "bash",
                    str(DEPLOY_SCRIPT),
                    "--skip-build",
                    "--dry-run",
                    "--source",
                    str(src),
                    "--target",
                    str(dst),
                ],
                capture_output=True,
                text=True,
                check=False,
            )
            self.assertNotEqual(res.returncode, 0)
            self.assertIn("index.html", res.stderr)


if __name__ == "__main__":
    unittest.main()
