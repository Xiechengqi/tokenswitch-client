"""Exercise the real Alpine startup branch with a private clock and fake OpenRC."""
from pathlib import Path
import subprocess
from tempfile import TemporaryDirectory
import unittest


class InstallerReadiness(unittest.TestCase):
    def run_case(self, *, database=False, running=False, ready_at=0, probe_cost=0):
        script = Path(__file__).resolve().parents[3] / "deploy/alpine/install.sh"
        source = script.read_text()
        # No root, network, service, host clock or system files are needed.
        settings = source[source.index("ready_seconds="):source.index("mkdir -p /usr/local/bin")]
        startup = source[source.index("wait_for_client() {"):]
        self.assertIn("</proc/uptime", startup)
        startup = startup.replace("</proc/uptime", "<clock")
        with TemporaryDirectory() as temp:
            root = Path(temp)
            if database:
                (root / "server-store.sqlite3").write_bytes(b"fixture")
            (root / "clock").write_text("800.90 0.00\n")
            (root / "active").write_text(str(int(running)) + "\n")
            tools = {
                "rc-update": 'echo "update $1" >> actions',
                "rc-service": """
case "$2" in
    status) read -r active <active; [ "$active" = 1 ] ;;
    start) echo start >> actions; echo 1 >active ;;
    stop) echo stop >> actions; echo 0 >active ;;
    *) exit 1 ;;
esac""",
            }
            for name, body in tools.items():
                file = root / name
                file.write_text("#!/bin/sh\n" + body + "\n")
                file.chmod(0o700)
            stubs = """
set -eu
dir=.
service=test
fail() { echo "$*" >&2; exit 1; }
sleep() {
    read -r current rest <clock
    echo "$((${current%%.*} + $1)).90 0.00" >clock
}
wget() {
    sleep "$cost"
    read -r current rest <clock
    [ "${current%%.*}" -ge "$target" ]
}
"""
            result = subprocess.run(
                ["/bin/sh", "-c", stubs + settings + startup],
                cwd=root, env={"PATH": temp, "target": str(800 + ready_at), "cost": str(probe_cost)},
                text=True, capture_output=True, timeout=5, check=False,
            )
            elapsed = int((root / "clock").read_text().split(".")[0]) - 800
            return result.returncode, elapsed, (root / "actions").read_text().splitlines()

    def test_sign_in_modes_keep_legacy_stdin_and_offline_fixtures(self):
        script = Path(__file__).resolve().parents[3] / "deploy/alpine/install.sh"
        source = script.read_text()
        start = source.index("        mode=")
        adapter = source[start:source.index("        esac", start)] + "        esac\n"
        stub = 'set -eu\nstage=client\nas_owner() { printf "%s\\n" "$@"; cat; }\n'
        for flag, expected in [
            ([], ["--password-stdin", "sample"]),
            (["--no-password"], ["--no-password"]),
            (["--offline"], ["--password-stdin", "--allow-offline", "--skip-router-claim",
                             "--client-subdomain", "edgefixture", "sample"]),
        ]:
            with self.subTest(flag=flag):
                result = subprocess.run(
                    ["/bin/sh", "-c", stub + adapter, "install.sh", "install", "asset", "digest",
                     "router", "owner", *flag],
                    text=True, input="sample\n", capture_output=True, timeout=5, check=True,
                )
                self.assertEqual(result.stdout.splitlines(),
                                 ["client", "init", "--router-url", "router", "--owner-email", "owner", *expected])

    def test_service_allows_cgroup_traversal_and_keeps_daemon_files_private(self):
        service = Path(__file__).resolve().parents[3] / "deploy/alpine/tokenswitch-client"
        # OpenRC sources the service before creating its root-owned cgroup.
        # supervise-daemon applies the separate umask variable to the Client.
        script = r"""
set -eu
umask "$2"
. "$1"
umask
printf '%s\n' "$umask"
"""
        for inherited in ("077", "022"):
            with self.subTest(inherited=inherited):
                result = subprocess.run(
                    ["/bin/sh", "-c", script, "openrc", str(service), inherited],
                    text=True, capture_output=True, timeout=5, check=True,
                )
                setup, daemon = (int(mask, 8) for mask in result.stdout.splitlines())
                self.assertEqual(0o777 & ~setup, 0o711)
                self.assertEqual(0o666 & ~setup, 0o600)
                self.assertEqual(daemon, 0o077)

    def test_existing_ledger_can_finish_a_slow_cold_start(self):
        self.assertEqual(self.run_case(database=True, ready_at=233), (0, 233, ["update add", "start"]))

    def test_unready_new_service_stops_at_deadline_including_probe_time(self):
        for database, limit in [(False, 60), (True, 360)]:
            with self.subTest(database=database):
                self.assertEqual(self.run_case(database=database, ready_at=500, probe_cost=1),
                                 (1, limit, ["update add", "start", "stop", "update del"]))

    def test_repeated_install_does_not_stop_a_running_service(self):
        self.assertEqual(self.run_case(database=True, running=True, ready_at=500), (1, 360, ["update add"]))
        self.assertEqual(self.run_case(database=True, running=True), (0, 0, ["update add"]))


if __name__ == "__main__":
    unittest.main()
