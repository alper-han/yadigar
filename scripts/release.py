"""Validate native build receipts and catalog their payloads without running them."""
import hashlib
import json
import mmap
import shutil
import subprocess
import sys
import tempfile
import tomllib
from pathlib import Path


def require(condition, message):
    if not condition:
        raise SystemExit(message)


def products(version):
    name = f"yadigar-{version}"
    groups = {"source-all": [f"{name}.tar.gz"]}
    seen = set()
    for row in json.loads(Path("packaging/targets.json").read_text()):
        if not row["release"]:
            continue
        target, arch = row["target"], row["arch"]
        deb = {"x86_64": "amd64", "aarch64": "arm64"}[arch]
        if target == "debian13":
            file = f"yadigar_{version}-1_{deb}.deb"
        elif target in ("fedora44", "fedora45", "tumbleweed"):
            dist = "tw" if target == "tumbleweed" else target.replace("fedora", "fc")
            file = f"{name}-1.{dist}.{arch}.rpm"
        elif target == "arch":
            file = f"{name}-1-{arch}.pkg.tar.zst"
        elif target == "appimage":
            file = f"{name}-{arch}.AppImage"
        else:
            raise SystemExit(f"unexpected release target: {target}")
        require(file not in seen, f"duplicate: {file}")
        seen.add(file)
        groups[f"{target}-{arch}"] = [file, "PKGBUILD"] if target == "arch" else [file]
    return groups


def digest(path):
    with path.open("rb") as file:
        return hashlib.file_digest(file, "sha256").hexdigest()


def manifest(root, names):
    return ''.join(f"{digest(root / name)}  {name}\n" for name in sorted(names)).encode()


def exact(root, names, directories=False):
    require(root.is_dir() and not root.is_symlink(), f"invalid directory: {root}")
    difference = {p.name for p in root.iterdir()} ^ set(names)
    require(not difference, f"unexpected or missing entries: {difference}")
    for name in names:
        p = root / name
        require(not p.is_symlink() and (p.is_dir() if directories else p.is_file() and p.stat().st_size),
                f"invalid entry: {p}")


def merge(version, groups, incoming, out):
    exact(incoming, groups, directories=True)
    source = incoming / "source-all" / groups["source-all"][0]
    files = {}
    for group, names in groups.items():
        folder = incoming / group
        exact(folder, names + ["receipt"])
        require(manifest(folder, names) == (folder / "receipt").read_bytes(), f"receipt mismatch: {group}")
        for name in names:
            if name == "PKGBUILD":
                recipe = Path("packaging/arch/PKGBUILD.in").read_text()
                expected = recipe.replace("@VERSION@", version).replace("@SHA256@", digest(source))
                require((folder / name).read_bytes() == expected.encode(), "invalid Arch source recipe")
            else:
                require(name not in files, f"duplicate: {name}")
            files[name] = folder / name
    out.mkdir()
    for name, path in files.items():
        shutil.copyfile(path, out / name)


def run(*args, **kwargs):
    subprocess.run(args, check=True, **kwargs)


def inventory(root):
    doc = root / "usr/share/doc/yadigar"
    sources = json.loads(Path("packaging/inputs.lock").read_text())["sources"]
    libs = {p.name for p in (root / "usr/lib").rglob("*.so*")}
    require("libgtk-4.so.1" in libs and "libgtk4-layer-shell.so.0" in libs, "missing GTK runtime")
    for tool in ("gdk-pixbuf-query-loaders", "gio-launch-desktop"):
        require((root / "usr/bin" / tool).is_file(), f"missing helper: {tool}")
        libs.add(tool)
    components = []
    for line in (doc / "inventory.tsv").read_text().splitlines():
        name, pkg, version, license_path = line.split("\t")
        require(name in libs and pkg and version, f"invalid inventory: {name}")
        libs.remove(name)
        if pkg in sources:
            require(version == sources[pkg]["version"], f"source mismatch: {pkg}")
        license_file = doc / license_path
        require(license_file.resolve().is_relative_to(doc / "licenses") and
                license_file.parent == doc / "licenses" / pkg and license_file.is_file() and
                license_file.stat().st_size, f"missing license: {pkg}")
        components.append({"name": pkg, "versionInfo": version, "filesAnalyzed": False,
                           "SPDXID": f"SPDXRef-Bundle-{len(components)}", "downloadLocation": "NOASSERTION",
                           "licenseDeclared": "NOASSERTION", "licenseConcluded": "NOASSERTION",
                           "copyrightText": "NOASSERTION", "sourceInfo": f"{name}: {license_path}"})
    require(not libs, f"missing library inventory: {libs}")
    return components


def unpack(asset, root):
    if asset.suffix == ".deb":
        run("dpkg-deb", "-x", asset, root)
    elif asset.suffix == ".AppImage":
        # Locate the SquashFS v4 superblock, including for the other CPU architecture.
        with asset.open("rb") as f, mmap.mmap(f.fileno(), 0, access=mmap.ACCESS_READ) as data:
            offset = data.find(b"hsqs")
            while offset >= 0 and data[offset + 28:offset + 32] != b"\x04\0\0\0":
                offset = data.find(b"hsqs", offset + 1)
            require(offset > 0, "missing SquashFS payload")
        run("unsquashfs", "-no-progress", "-offset", str(offset), "-d", root, asset)
        return inventory(root)
    else:
        root.mkdir()
        run("bsdtar", "-xf", asset, "-C", root)
    return []


def catalog(asset, source, crates):
    with tempfile.TemporaryDirectory() as temp:
        root = Path(temp) / "payload"
        components = unpack(asset, root)
        if asset == source:
            lock = root / source.name.removesuffix(".tar.gz") / "Cargo.lock"
            require(lock.read_bytes() == Path("Cargo.lock").read_bytes(), "source lock mismatch")
        else:
            binary = root / "usr/libexec/yadigar/yadigar"
            require(binary.is_file() and not binary.is_symlink(), f"no installed ELF: {asset}")
            machine = 183 if "aarch64" in asset.name or "arm64" in asset.name else 62
            with binary.open("rb") as f:
                header = f.read(20)
            require(header[:6] == b"\x7fELF\x02\x01" and int.from_bytes(header[18:], "little") == machine,
                    f"wrong ELF: {asset}")
            # Include the exact build inputs even when the stripped ELF lacks Rust metadata.
            shutil.copyfile("Cargo.lock", root / "Cargo.lock")
        output = Path(f"{asset}.spdx.json")
        run("syft", "scan", f"dir:{root}", "--source-name", asset.name, "-q", "-o", f"spdx-json={output}")
        doc = json.loads(output.read_text())
        actual = {(p["name"], p.get("versionInfo")) for p in doc["packages"] if "Cargo.lock" in p.get("sourceInfo", "")}
        require(doc["spdxVersion"].startswith("SPDX-") and crates and crates <= actual,
                f"incomplete Rust inventory: {crates - actual}")
        if components:
            doc["packages"].extend(components)
            output.write_text(json.dumps(doc, indent=2) + "\n")


def main(version, command, directory, *args):
    groups = products(version)
    root = Path(directory)
    if command == "merge":
        merge(version, groups, root, Path(args[0]))
        return
    files = set().union(*groups.values())
    artifacts = sorted(files - {"PKGBUILD"})
    signed = files | {f"{name}.spdx.json" for name in artifacts}
    checksums = root / "SHA256SUMS"
    if command == "prepare":
        exact(root, files)
        crates = {(p["name"], p["version"]) for p in tomllib.loads(Path("Cargo.lock").read_text())["package"]}
        for name in artifacts:
            catalog(root / name, root / groups["source-all"][0], crates)
        checksums.write_bytes(manifest(root, signed))
        exact(root, signed | {"SHA256SUMS"})
    elif command == "verify":
        exact(root, signed | {"SHA256SUMS", "SHA256SUMS.sig"})
        run("openssl", "pkeyutl", "-verify", "-rawin", "-pubin", "-inkey", args[0],
            "-in", checksums, "-sigfile", root / "SHA256SUMS.sig")
        require(checksums.read_bytes() == manifest(root, signed), "asset or checksum mismatch")
    else:
        raise SystemExit("unknown command")
    run("sha256sum", "-c", "--strict", "SHA256SUMS", cwd=root)


if __name__ == "__main__":
    main(*sys.argv[1:])
