"""Writes an offline bundle's manifest.json (policy-engine D235), run by build-bundle.sh:

    python -I bundle-manifest.py BUNDLE_DIR RELEASE [--base-url URL]

The bundled files (core, cast, zkAPI, Python, the pipeline's wheels, the pipeline, both injection
models, the headless browser) must already be in BUNDLE_DIR, and PY_VERSION and FOUNDRY_VERSION
set (build-bundle.sh does both). In the manifest each is its file name, read from beside the
manifest at install time; with --base-url, each becomes BASE_URL/NAME instead, for when the same
files are hosted. Ollama stays upstream's URL, pinned to the SHA-256 its release publishes. Every
file is checked against its SHA-256 before use.
"""
import hashlib
import json
import os
import sys
import urllib.request
from pathlib import Path

OLLAMA_VERSION = "0.40.19"
OLLAMA_BASE = f"https://github.com/ollama/ollama/releases/download/v{OLLAMA_VERSION}/"
EXTENSION_ID = "efbnkdiacejkfegcmcagkbiaeofljflh"  # pinned by the key in extension/manifest.json
P = "/opt/ef-pipeline"
VPY = f"{P}/venv/bin/python"


def upstream(sums_url: str, name: str, base: str) -> dict:
    """The file's URL and the SHA-256 its release publishes."""
    for line in urllib.request.urlopen(sums_url, timeout=60).read().decode().splitlines():
        digest, _, file = line.partition("  ")
        if file.lstrip("*./") == name:
            return {"url": base + name, "sha256": digest}
    raise SystemExit(f"{name} is not in {sums_url}")


def main() -> None:
    args = sys.argv[1:]
    base_url = None
    if "--base-url" in args:
        i = args.index("--base-url")
        base_url = args[i + 1].rstrip("/") + "/"
        del args[i:i + 2]
    if len(args) != 2:
        raise SystemExit(__doc__)
    bundle, release = Path(args[0]), args[1]

    def ours(name: str) -> dict:
        data = (bundle / name).read_bytes()
        return {"url": (base_url or "") + name, "sha256": hashlib.sha256(data).hexdigest(),
                "source": "this bundle" if base_url is None else base_url,
                "size_mb": max(1, round(len(data) / 2**20))}

    def c(id: str, name: str, version: str, **kw) -> dict:
        return {"id": id, "name": name, "version": version, "source": "upstream", "size_mb": 1, **kw}

    browser_check = ("for b in {dest}/chromium_headless_shell-*/chrome-headless-shell-linux64/chrome-headless-shell; do "
                     "m=$(ldd \"$b\" | grep 'not found'); [ -z \"$m\" ] || "
                     "{ echo \"the headless browser is missing system libraries:\"; echo \"$m\"; exit 1; }; done")
    comps = [
        c("core", "Garuda wallet: policy engine, wallet, native host", release, dest="/opt/garuda/core", **ours("core.tar.gz")),
        c("cast", "Foundry cast", os.environ["FOUNDRY_VERSION"], dest="/opt/garuda/foundry", **ours("cast.tar.gz")),
        c("zkapi", "zkAPI client", "0.1.6", dest="/opt/garuda/zkapi", **ours("zkapi.tar.gz")),
        c("python", "Python", os.environ["PY_VERSION"], dest=P,  # the archive holds python/
          run=[f"{P}/python/bin/python3.14", "-m", "venv", f"{P}/venv"], **ours("python.tar.gz")),
        # The wheels and their lock; installed with no index, then removed.
        c("pydeps", "Pipeline packages", release, dest=f"{P}/wheels",
          run=["/bin/sh", "-c", f"{VPY} -m pip install -q --disable-pip-version-check --no-index "
               "--find-links {dest}/wheels --require-hashes --no-deps -r {dest}/requirements.lock && rm -rf {dest}"],
          **ours("wheels.tar.gz")),
        c("pipeline", "Pipeline", release, dest=f"{P}/app",
          run=["/bin/sh", "-c", f"echo {{dest}} > {P}/venv/lib/python3.14/site-packages/ef_pipeline.pth"],
          **ours("pipeline.tar.gz")),
        c("injection-model", "Document injection model (650)", "b5bb196c", dest=f"{P}/models",
          **ours("document-model.tar.gz")),
        c("web-model", "Web and paste injection model (2.9)", "ebadd4c6", dest=f"{P}/web_models",
          **ours("web-model.tar.gz")),
        c("tesseract", "Tesseract", "distro", packages={"deb": "tesseract-ocr tesseract-ocr-eng",
                                                         "rpm": "tesseract tesseract-langpack-eng"}, size_mb=30),
        c("tor", "Tor, for chain traffic and remote models", "distro", packages={"deb": "tor", "rpm": "tor"}, size_mb=10),
        c("curl", "HTTPS for exchange rates and coding agent setup", "distro",
          packages={"deb": "curl ca-certificates", "rpm": "/usr/bin/curl wget ca-certificates"}, size_mb=2),
        c("browser-libs", "Libraries for the headless browser", "distro", when={"browser": "install"}, size_mb=40, packages={
            "deb": "libglib2.0-0t64|libglib2.0-0 libnspr4 libnss3 libatk1.0-0t64|libatk1.0-0 "
                   "libatk-bridge2.0-0t64|libatk-bridge2.0-0 libatspi2.0-0t64|libatspi2.0-0 libx11-6 libxcomposite1 "
                   "libxdamage1 libxext6 libxfixes3 libxrandr2 libgbm1 libxcb1 libxkbcommon0 libasound2t64|libasound2",
            "rpm": "glib2 nspr nss atk at-spi2-atk at-spi2-core libX11 libXcomposite libXdamage libXext libXfixes "
                   "libXrandr mesa-libgbm libxcb libxkbcommon alsa-lib"}),
        c("browser", "Chromium headless shell", release, dest=f"{P}/browsers", when={"browser": "install"},
          run=["/bin/sh", "-c", browser_check], **ours("browsers.tar.gz")),
        c("libreoffice", "LibreOffice", "distro", when={"office": "install"}, size_mb=400,
          packages={"deb": "libreoffice-writer libreoffice-calc", "rpm": "libreoffice-writer libreoffice-calc"}),
        c("vulkan", "Vulkan runtime", "distro", when={"accel": "vulkan", "ollama": "yes"}, size_mb=30,
          packages={"deb": "mesa-vulkan-drivers", "rpm": "mesa-vulkan-drivers"}),
        c("ollama", "Ollama", OLLAMA_VERSION, dest="/opt/garuda/ollama", when={"ollama": "yes"}, size_mb=1700,
          **upstream(OLLAMA_BASE + "sha256sum.txt", "ollama-linux-amd64.tar.zst", OLLAMA_BASE)),
        c("ollama-rocm", "Ollama for ROCm", OLLAMA_VERSION, dest="/opt/garuda/ollama", size_mb=1100,
          when={"ollama": "yes", "accel": "rocm"},
          **upstream(OLLAMA_BASE + "sha256sum.txt", "ollama-linux-amd64-rocm.tar.zst", OLLAMA_BASE)),
        c("qllm-9b", "Extractor model qwen3.5:9b", "ollama", model="qwen3.5:9b", when={"qmodel": "qwen3.5:9b"}, size_mb=6600),
        c("qllm-4b", "Extractor model qwen3.5:4b", "ollama", model="qwen3.5:4b", when={"qmodel": "qwen3.5:4b"}, size_mb=3400),
        c("pllm-27b", "Planner model qwen3.8:27b", "ollama", model="qwen3.8:27b", when={"pmodel": "qwen3.8:27b"}, size_mb=17000),
    ]
    manifest = {"release": release, "demo": False, "extension_id": EXTENSION_ID, "components": comps}
    (bundle / "manifest.json").write_text(json.dumps(manifest, indent=1) + "\n")
    print(f"manifest.json: {len(comps)} components, release {release}")


if __name__ == "__main__":
    main()
