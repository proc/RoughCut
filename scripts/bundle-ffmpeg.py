#!/usr/bin/env python3
"""Copy ffmpeg and ffprobe into an app bundle together with every non-system library they load.

    bundle-ffmpeg.py <App.app> <ffmpeg> <ffprobe>

The tools go to Contents/MacOS and the libraries to Contents/Frameworks. Every reference between
them is rewritten to point inside the bundle, so the app no longer needs FFmpeg on the machine.
The files are left unsigned; the caller signs them.
"""
import os
import shutil
import subprocess
import sys

SYSTEM = ("/usr/lib/", "/System/")


def run(*args):
    return subprocess.check_output(args, text=True, stderr=subprocess.STDOUT)


def references(path):
    """Library names a binary asks for, as written in the binary."""
    lines = run("otool", "-L", path).splitlines()[1:]
    own = run("otool", "-D", path).splitlines()[1:]
    return [l.split(" (compatibility")[0].strip() for l in lines if l.split(" (compatibility")[0].strip() not in own]


def rpaths(path):
    out, lines = [], run("otool", "-l", path).splitlines()
    for i, line in enumerate(lines):
        if "LC_RPATH" in line:
            for l in lines[i : i + 4]:
                if l.strip().startswith("path "):
                    out.append(l.strip()[5:].split(" (offset")[0])
    return out


def locate(ref, user, tool_dir):
    """The file on disk that `ref`, found in the binary originally at `user`, stands for."""
    here = os.path.dirname(user)
    if ref.startswith("@loader_path/"):
        return os.path.join(here, ref[len("@loader_path/") :])
    if ref.startswith("@executable_path/"):
        return os.path.join(tool_dir, ref[len("@executable_path/") :])
    if ref.startswith("@rpath/"):
        for rp in rpaths(user) + [here]:
            rp = rp.replace("@loader_path", here).replace("@executable_path", tool_dir)
            candidate = os.path.join(rp, ref[len("@rpath/") :])
            if os.path.exists(candidate):
                return candidate
        sys.exit(f"error: cannot find {ref}, needed by {user}")
    return ref


def main():
    app, tools = sys.argv[1], sys.argv[2:]
    macos, frameworks = os.path.join(app, "Contents", "MacOS"), os.path.join(app, "Contents", "Frameworks")
    os.makedirs(frameworks, exist_ok=True)
    tool_dir = os.path.dirname(os.path.realpath(tools[0]))

    # (where it came from, where it is in the bundle, whether it is a tool)
    todo, copied = [], {}
    for tool in tools:
        dest = os.path.join(macos, os.path.basename(tool))
        shutil.copyfile(os.path.realpath(tool), dest)
        os.chmod(dest, 0o755)
        todo.append((os.path.realpath(tool), dest, True))

    while todo:
        origin, bundled, is_tool = todo.pop()
        changes = []
        for ref in references(origin):
            if ref.startswith(SYSTEM):
                continue
            source = os.path.realpath(locate(ref, origin, tool_dir))
            if not os.path.isfile(source):
                sys.exit(f"error: {ref}, needed by {origin}, is missing")
            name = os.path.basename(ref)
            if copied.setdefault(name, source) != source:
                sys.exit(f"error: two different libraries are both called {name}")
            dest = os.path.join(frameworks, name)
            if not os.path.exists(dest):
                shutil.copyfile(source, dest)
                os.chmod(dest, 0o644)
                todo.append((source, dest, False))
            prefix = "@executable_path/../Frameworks/" if is_tool else "@loader_path/"
            changes += ["-change", ref, prefix + name]
        if not is_tool:
            changes += ["-id", "@rpath/" + os.path.basename(bundled)]
        if changes:
            run("install_name_tool", *changes, bundled)

    # Nothing in the bundle may still point outside it.
    for folder in (macos, frameworks):
        for f in sorted(os.listdir(folder)):
            path = os.path.join(folder, f)
            if f == os.path.basename(app).removesuffix(".app").lower():
                continue
            stray = [r for r in references(path) if not r.startswith(SYSTEM + ("@executable_path/", "@loader_path/"))]
            if stray:
                sys.exit(f"error: {path} still refers to {stray}")
    size = sum(os.path.getsize(os.path.join(frameworks, f)) for f in os.listdir(frameworks))
    print(f"{len(copied)} libraries, {size / 1e6:.0f} MB")


if __name__ == "__main__":
    main()
