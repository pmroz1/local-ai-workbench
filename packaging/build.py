"""Build the Windows x64 distribution from locked, locally cached dependencies."""
from pathlib import Path
import hashlib
import json
import subprocess
import tomllib
import zipfile

ROOT = Path(__file__).resolve().parents[1]
TARGET = ROOT / "target" / "package"
VERSION = tomllib.loads((ROOT / "crates/app/Cargo.toml").read_text())["package"]["version"]
BUNDLE = "LocalAIWorkbench-" + VERSION + "-windows-x64"


def cargo(*args):
    return subprocess.check_output(["cargo", *args], cwd=ROOT, encoding="utf-8")


def notices():
    meta = json.loads(cargo("metadata", "--offline", "--locked", "--format-version", "1",
                            "--filter-platform", "x86_64-pc-windows-msvc"))
    active = set(cargo("tree", "--offline", "--locked", "-p", "workbench-app", "--prefix", "none",
                       "-e", "normal,build", "--no-dedupe", "--format", "{p}").splitlines())
    lines = ["Local AI Workbench dependency inventory",
             "Includes build dependencies. License identifiers and available bundled notice files follow."]
    texts = {}
    for pkg in sorted(meta["packages"], key=lambda p: (p["name"], p["version"])):
        key = pkg["name"] + " v" + pkg["version"]
        if not pkg["source"] or key not in active:
            continue
        lines.append("\n" + key + " | " + (pkg["license"] or "see notice"))
        lines.append("https://crates.io/crates/" + pkg["name"] + "/" + pkg["version"])
        if pkg["authors"]:
            lines.append(", ".join(pkg["authors"]))
        base = Path(pkg["manifest_path"]).parent
        for path in sorted(base.rglob("*")):
            if not path.is_file() or not path.name.lower().startswith(("license", "licence", "notice", "copying", "ofl.")):
                continue
            if path.suffix.lower() in (".rs", ".toml", ".json"):
                continue
            text = path.read_text(encoding="utf-8", errors="replace").strip()
            if text and "\0" not in text:
                ref = texts.setdefault(text, len(texts) + 1)
                lines.append(f"{path.relative_to(base).as_posix()} [{ref}]")
    for text, ref in texts.items():
        lines.append(f"\n--- [{ref}] ---\n{text}")
    return "\n".join(lines).encode()


def main():
    if "host: x86_64-pc-windows-msvc" not in subprocess.check_output(["rustc", "-vV"], text=True):
        raise SystemExit("Build on Windows with the x86_64 MSVC toolchain")
    cargo("build", "--offline", "--release", "--locked", "-p", "workbench-app", "--target-dir", str(TARGET))
    files = {name: (ROOT / name).read_bytes() for name in [
        "README.md", "ARCHITECTURE.md", "ROADMAP.md", "TASKS.md",
        "extensions/clean-notes.json", "extensions/research-brief.json",
        "assets/diagnostic-api.json", "assets/video-diagnostic-api.json",
        "crates/knowledge/tests/field-notes.pdf"]}
    files["local-ai-workbench.exe"] = (TARGET / "release/local-ai-workbench.exe").read_bytes()
    files["Install.ps1"] = (ROOT / "packaging/Install.ps1").read_bytes()
    files["VERSION.txt"] = (VERSION + "\n").encode()
    files["THIRD-PARTY-NOTICES.txt"] = notices()
    files["SHA256SUMS.txt"] = "".join(hashlib.sha256(data).hexdigest() + "  " + name + "\n"
                                     for name, data in sorted(files.items())).encode()
    folder = ROOT / "dist"
    folder.mkdir(exist_ok=True)
    artifact = folder / (BUNDLE + ".zip")
    with zipfile.ZipFile(artifact, "w", compression=zipfile.ZIP_DEFLATED) as z:
        for name, data in sorted(files.items()):
            z.writestr(zipfile.ZipInfo(BUNDLE + "/" + name), data, compress_type=zipfile.ZIP_DEFLATED)
    with zipfile.ZipFile(artifact) as z:
        assert z.testzip() is None
        for name, data in files.items():
            assert z.read(BUNDLE + "/" + name) == data
    digest = hashlib.sha256(artifact.read_bytes()).hexdigest()
    artifact.with_suffix(".zip.sha256").write_text(digest + "  " + artifact.name + "\n", encoding="ascii")
    print(artifact, digest)


if __name__ == "__main__":
    main()
