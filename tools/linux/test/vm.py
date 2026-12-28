#!/usr/bin/env python3
"""Clean Linux systems in virtual machines, to try the packages in: nothing of this computer is seen or changed there.

    vm.py images                       fetches the systems (3 GB) and checks them against the signatures of their makers
    vm.py prepare SYSTEM               a fresh one with a graphical desktop and a user who sits at it; done once
    vm.py start SYSTEM                 starts a copy of it, which `stop` forgets
    vm.py run SYSTEM COMMAND           over ssh, as the user; `put SYSTEM FILES` copies into his home folder, `get SYSTEM FILE TO` back
    vm.py picture SYSTEM FILE.png      what is on its screen
    vm.py click SYSTEM X Y [BUTTON]    the mouse; `move`, and `key SYSTEM ctrl-p`, `type SYSTEM TEXT` for the keyboard
    vm.py wake SYSTEM                  after it has gone to sleep
    vm.py stop SYSTEM

Systems: jammy noble debian fedora arch. Needs qemu-system-x86_64 and /dev/kvm, no root, and the display of nobody: the screen of
the machine exists only in its memory.
"""
import http.server, json, os, pathlib, socket, subprocess, sys, threading, time

STORE = pathlib.Path(__file__).resolve().parents[3] / ".tools/linux"
IMAGES = STORE / "dl"
PLACE = STORE.resolve() / "vm"
APT = "apt-get -qy install --no-install-recommends weston xwayland libgl1-mesa-dri libegl1 fonts-dejavu-core picocom dbus-user-session polkitd pkexec x11-xkb-utils"
SYSTEMS = {
    # image, port for ssh, packages
    "jammy": ("ubuntu-22.04-minimal-cloudimg-amd64.img", 22601, 
              # its own kernel, made for virtual machines, has no virtual USB port
              f"apt-get update; {APT} linux-image-virtual && apt-get -qy install linux-modules-extra-$(ls /lib/modules | grep generic) && rm /boot/*-kvm && update-grub"),
    "noble": ("ubuntu-24.04-minimal-cloudimg-amd64.img", 22602, f"apt-get update; {APT} linux-modules-extra-$(uname -r)"),
    "debian": ("debian-12-genericcloud-amd64.qcow2", 22603, f"apt-get update; {APT} linux-image-amd64 && rm /boot/*cloud* && update-grub"),
    "fedora": ("Fedora-Cloud-Base-Generic-45-1.4.x86_64.qcow2", 22604,
               "dnf -qy install weston xorg-x11-server-Xwayland mesa-dri-drivers dejavu-sans-fonts picocom kernel-modules kernel-modules-extra tar xz polkit libxkbcommon-x11 libXcursor libXi"
               # its new terminal for the bare screen would keep it from Weston
               " && systemctl disable 'kmsconvt@tty1'; systemctl mask 'kmsconvt@tty1'"),
    "arch": ("Arch-Linux-x86_64-cloudimg.qcow2", 22605,
             "pacman -Syu --noconfirm --needed weston xorg-xwayland mesa ttf-dejavu picocom polkit libxkbcommon-x11 libxcursor libxi"),
}
WIDTH, HEIGHT = 1280, 800

# He sits at the computer: a session at its screen, as a login manager starts it, with Weston as the desktop, which draws with the
# processor. The type matters: of several sessions of a person, logind takes the graphical one for the one at the screen.
DESKTOP = """[Unit]
After=systemd-user-sessions.service dbus.socket getty@tty1.service
Conflicts=getty@tty1.service
ConditionPathExists=/home/person/desktop
[Service]
User=person
PAMName=login
WorkingDirectory=/home/person
TTYPath=/dev/tty1
TTYReset=yes
TTYVHangup=yes
TTYVTDisallocate=yes
StandardInput=tty-fail
UtmpIdentifier=tty1
UtmpMode=user
Environment=XDG_SESSION_TYPE=wayland XDG_SESSION_CLASS=user LIBGL_ALWAYS_SOFTWARE=1
ExecStart=/bin/sh -c "exec weston --socket=wayland-1 --idle-time=0 > /home/person/weston.log 2>&1"
[Install]
WantedBy=multi-user.target
"""


def user_data(packages, key):
    config = {
        "users": [{"name": "person", "shell": "/bin/bash", "sudo": "ALL=(ALL) NOPASSWD:ALL", "lock_passwd": True, "ssh_authorized_keys": [key]}],
        "write_files": [
            {"path": "/etc/systemd/system/desktop.service", "content": DESKTOP},
        ],
        "runcmd": [["sh", "-c", f"({packages}) > /var/log/packages.log 2>&1; echo $? > /var/log/packages.done"]],
    }
    return "#cloud-config\n" + json.dumps(config)


def ssh(name, *words, **more):
    options = ["-i", str(PLACE / "key"), "-o", "StrictHostKeyChecking=no", "-o", "UserKnownHostsFile=/dev/null", "-o", "LogLevel=ERROR", "-o", "ConnectTimeout=3"]
    return subprocess.run(["ssh", *options, "-p", str(SYSTEMS[name][1]), "person@127.0.0.1", *words], **more)


def scp(name, *files):
    options = ["-qr", "-i", str(PLACE / "key"), "-o", "StrictHostKeyChecking=no", "-o", "UserKnownHostsFile=/dev/null", "-o", "LogLevel=ERROR"]
    return subprocess.run(["scp", *options, "-P", str(SYSTEMS[name][1]), *files]).returncode


def boot(name, disk, seed=None):
    words = ["qemu-system-x86_64", "-name", f"boardsim-{name}", "-accel", "kvm", "-cpu", "host", "-global", "PIIX4_PM.disable_s3=0", "-smp", "2", "-m", "2560",
             "-drive", f"file={disk},if=virtio,discard=unmap", "-nic", f"user,model=virtio-net-pci,hostfwd=tcp:127.0.0.1:{SYSTEMS[name][1]}-:22",
             "-vga", "none", "-device", f"virtio-vga,xres={WIDTH},yres={HEIGHT}", "-display", "none", "-device", "virtio-tablet-pci", "-device", "virtio-keyboard-pci",
             "-qmp", f"unix:{PLACE}/{name}.qmp,server=on,wait=off", "-serial", f"file:{PLACE}/{name}.log", "-daemonize", "-pidfile", f"{PLACE}/{name}.pid"]
    if seed:
        words += ["-smbios", f"type=1,serial=ds=nocloud{'-net' if name == 'debian' else ''};s=http://10.0.2.2:{seed}/"]
    subprocess.run(["nice", "-n", "15", *words], check=True)


def until(name, command, seconds):
    end = time.time() + seconds
    while time.time() < end:
        if ssh(name, command, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL).returncode == 0:
            return
        time.sleep(1)
    stop(name)
    sys.exit(f"{name}: waited {seconds} s in vain for: {command}")


def prepare(name):
    image, _, packages = SYSTEMS[name]
    disk = PLACE / f"{name}-ready.qcow2"
    if disk.exists():
        return
    if not (PLACE / "key").exists():
        subprocess.run(["ssh-keygen", "-qt", "ed25519", "-N", "", "-f", str(PLACE / "key")], check=True)
    making = PLACE / f"{name}-making.qcow2"
    making.unlink(missing_ok=True)
    subprocess.run(["qemu-img", "create", "-q", "-f", "qcow2", "-b", str((IMAGES / image).resolve()), "-F", "qcow2", str(making), "20G"], check=True)
    files = {"/user-data": user_data(packages, (PLACE / "key.pub").read_text().strip()), "/meta-data": f"instance-id: {name}\nlocal-hostname: {name}\n"}

    class Seed(http.server.BaseHTTPRequestHandler):
        def do_GET(self):
            text = files.get(self.path, "" if self.path == "/vendor-data" else None)
            self.send_response(404 if text is None else 200)
            self.end_headers()
            self.wfile.write((text or "").encode())

        def log_message(self, *_):
            pass

    server = http.server.HTTPServer(("127.0.0.1", 0), Seed)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    boot(name, making, server.server_port)
    until(name, "true", 300)
    until(name, "test -e /var/log/packages.done", 2400)
    ok = ssh(name, "test $(cat /var/log/packages.done) = 0").returncode == 0
    if not ok:
        ssh(name, "tail -5 /var/log/packages.log")
        stop(name)
        sys.exit(f"{name}: packages failed")
    ssh(name, "touch ~/desktop; sudo systemctl enable desktop; sudo touch /etc/cloud/cloud-init.disabled; sudo systemctl daemon-reload; sudo poweroff")
    wait_end(name)
    making.rename(disk)


def start(name):
    disk = PLACE / f"{name}.qcow2"
    disk.unlink(missing_ok=True)
    subprocess.run(["qemu-img", "create", "-q", "-f", "qcow2", "-b", str(PLACE / f"{name}-ready.qcow2"), "-F", "qcow2", str(disk)], check=True)
    boot(name, disk)
    until(name, "test -e /run/user/1000/wayland-1 || test -e /run/user/1001/wayland-1", 120)


def process(name):
    try:
        return int((PLACE / f"{name}.pid").read_text())
    except (FileNotFoundError, ValueError):  # the machine takes the file away when it ends
        return None


def wait_end(name, number=None, seconds=60):
    number = number or process(name)
    end = time.time() + seconds
    while number and pathlib.Path(f"/proc/{number}").exists() and time.time() < end:
        time.sleep(0.2)


def stop(name):
    number = process(name)
    if number and pathlib.Path(f"/proc/{number}/cmdline").exists():
        qmp(name, "quit")
        wait_end(name, number)
    for file in (f"{name}.pid", f"{name}.qcow2", f"{name}.qmp"):
        (PLACE / file).unlink(missing_ok=True)


def qmp(name, *orders):
    """Orders for the machine itself: a name, or a name and its arguments."""
    with socket.socket(socket.AF_UNIX) as line:
        line.connect(str(PLACE / f"{name}.qmp"))
        file = line.makefile("rw")
        file.readline()
        for order in ("qmp_capabilities", *orders):
            order = {"execute": order} if isinstance(order, str) else {"execute": order[0], "arguments": order[1]}
            file.write(json.dumps(order) + "\n")
            file.flush()
            while True:
                answer = json.loads(file.readline() or '{"return": null}')
                if "error" in answer:
                    sys.exit(answer["error"]["desc"])
                if "return" in answer:
                    break
        return answer["return"]


def mouse(name, x, y, button=None):
    place = [{"type": "abs", "data": {"axis": axis, "value": int(at * 32767 / size)}} for axis, at, size in (("x", x, WIDTH), ("y", y, HEIGHT))]
    qmp(name, ("input-send-event", {"events": place}))
    if button:
        time.sleep(0.15)
        for down in (True, False):
            qmp(name, ("input-send-event", {"events": [{"type": "btn", "data": {"down": down, "button": button}}]}))
            time.sleep(0.12)


SIGNS = {" ": "spc", "/": "slash", ".": "dot", "-": "minus", "_": "shift-minus", "~": "shift-grave_accent", "\n": "ret", ":": "shift-semicolon", ",": "comma", "=": "equal", "+": "shift-equal"}


def key(name, *keys):
    for words in keys:
        chord = [{"type": "qcode", "data": word} for word in words.split("-")]
        qmp(name, ("send-key", {"keys": chord}))
        time.sleep(0.05)


def wake(name):
    """Waits until it sleeps, for good, and presses its power button."""
    for _ in range(900):
        if qmp(name, "query-status")["status"] == "suspended":
            time.sleep(2)
            qmp(name, "system_wakeup")
            return until(name, "true", 30)
        time.sleep(0.1)
    sys.exit(f"{name} does not sleep")


def images():
    subprocess.run(["sh", str(pathlib.Path(__file__).with_name("images.sh")), str(IMAGES)], check=True)


def main():
    PLACE.mkdir(parents=True, exist_ok=True)
    if len(sys.argv) == 2 and sys.argv[1] == "images":
        return images()
    if len(sys.argv) < 3 or sys.argv[2] not in SYSTEMS:
        sys.exit(__doc__)
    what, name, rest = sys.argv[1], sys.argv[2], sys.argv[3:]
    if what == "run":
        sys.exit(ssh(name, *rest).returncode)
    elif what == "put":
        sys.exit(scp(name, *rest, "person@127.0.0.1:"))
    elif what == "get":
        sys.exit(scp(name, f"person@127.0.0.1:{rest[0]}", rest[1]))
    elif what == "picture":
        qmp(name, ("screendump", {"filename": os.path.abspath(rest[0]), "format": "png"}))
    elif what == "click":
        mouse(name, float(rest[0]), float(rest[1]), rest[2] if len(rest) > 2 else "left")
    elif what == "move":
        mouse(name, float(rest[0]), float(rest[1]))
    elif what == "key":
        key(name, *rest)
    elif what == "type":
        key(name, *(SIGNS.get(sign, f"shift-{sign.lower()}" if sign.isupper() else sign) for sign in " ".join(rest)))
    elif what in ("prepare", "start", "stop", "wake"):
        {"prepare": prepare, "start": start, "stop": stop, "wake": wake}[what](name)
    else:
        sys.exit(__doc__)


main()
