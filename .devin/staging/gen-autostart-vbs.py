# Regenerates the two Startup-folder VBS autostarters with the current toolkit path.
# VBS files are written as UTF-16 with BOM — Windows Script Host requires this
# encoding to correctly read non-ASCII (Cyrillic) paths; UTF-8 is not reliable.
import os
import sys

STARTUP = os.path.join(os.environ["APPDATA"], "Microsoft", "Windows", "Start Menu", "Programs", "Startup")

ROOT = os.path.join(os.path.expanduser("~"), "OneDrive", "Рабочий стол", "devin-toolkit")
PYTHONW = os.path.join(os.path.expanduser("~"), "AppData", "Local", "Python", "bin", "pythonw.exe")


def vbs_string_literal(text):
    """Wrap text into a VBScript string literal (quotes doubled per VBScript rules)."""
    return '"' + text.replace('"', '""') + '"'


def run_line(command_line):
    """Build: sh.Run "<vbs-escaped command line>", 0, False"""
    return "sh.Run " + vbs_string_literal(command_line) + ", 0, False"


def vbs(header_lines, cwd, command_line):
    lines = list(header_lines)
    lines.append('Set sh = CreateObject("Wscript.Shell")')
    lines.append("sh.CurrentDirectory = " + vbs_string_literal(cwd))
    lines.append(run_line(command_line))
    return "\r\n".join(lines) + "\r\n"


daemon_exe = os.path.join(ROOT, "core-rust", "target", "release", "devin-tab-cli.exe")
gateway_py = os.path.join(ROOT, "server", "gateway.py")

DAEMON = vbs(
    [
        "' Autostart for the DevinTabAPI daemon (ws://127.0.0.1:8793) - hidden, no console.",
        "' Lives independently of Devin Desktop processes.",
    ],
    os.path.join(ROOT, "core-rust"),
    '"{}" daemon'.format(daemon_exe),
)

GATEWAY = vbs(
    [
        "' Автозапуск шлюза данных субагентов (порт 8792) - скрыто, без консоли.",
        "' Живёт независимо от процессов Devin Desktop.",
    ],
    os.path.join(ROOT, "server"),
    '"{}" "{}"'.format(PYTHONW, gateway_py),
)

errors = []
for name, content in [("devin-tab-daemon.vbs", DAEMON), ("devin-subagent-gateway.vbs", GATEWAY)]:
    path = os.path.join(STARTUP, name)
    try:
        # UTF-16 with BOM — the "utf-16" codec writes the BOM automatically.
        with open(path, "w", encoding="utf-16", newline="") as f:
            f.write(content)
        print("written:", path)
    except OSError as exc:
        errors.append((path, exc))
        print("FAILED:", path, exc)

# sanity check: paths referenced must exist
for probe in [daemon_exe, gateway_py, PYTHONW]:
    print(("exists : " if os.path.exists(probe) else "MISSING: ") + probe)

sys.exit(1 if errors else 0)
