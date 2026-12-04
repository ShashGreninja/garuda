"""Write the manifest for a native macOS Garuda bundle."""

import base64
import hashlib
import json
import sys
from pathlib import Path


def main():
    directory, release, arch, extension = sys.argv[1:]
    bundle = Path(directory)
    digest = hashlib.sha256(base64.b64decode(json.loads(Path(extension).read_text())["key"])).hexdigest()
    extension_id = digest[:32].translate(str.maketrans("0123456789abcdef", "abcdefghijklmnop"))
    install = "/opt/garuda"
    pipeline = "/opt/ef-pipeline"
    python = f"{pipeline}/venv/bin/python"
    components = []

    def component(id, name, **fields):
        components.append({"id": id, "name": name, "version": release, **fields})

    def file(id, name, filename, dest, **fields):
        path = bundle / filename
        with path.open("rb") as stream:
            checksum = hashlib.file_digest(stream, "sha256").hexdigest()
        component(id, name, url=filename, sha256=checksum, dest=dest, source="this bundle",
                  size_mb=max(1, round(path.stat().st_size / 2**20)), **fields)

    file("core", "Garuda wallet and native host", "core.tar.gz", f"{install}/core")
    file("cast", "Foundry cast", "cast.tar.gz", f"{install}/foundry")
    file(f"tor-{arch}", "Tor", "tor.tar.gz", f"{install}/tor", when={"arch": arch})
    if arch == "arm64" and (bundle / "zkapi.tar.gz").is_file():
        file("zkapi-arm64", "zkAPI client and proof files", "zkapi.tar.gz", f"{install}/zkapi",
             when={"arch": "arm64", "privacy": "maximum"})
    file("python", "Python", "python.tar.gz", pipeline,
         run=[f"{pipeline}/python/bin/python3.14", "-m", "venv", f"{pipeline}/venv"])
    file("pydeps", "Locked pipeline packages", "wheels.tar.gz", f"{pipeline}/wheels",
         run=[python, "-I", "-m", "pip", "install", "--no-index", "--disable-pip-version-check",
              "--find-links", "{dest}/wheels", "--require-hashes", "--no-deps", "-r", "{dest}/requirements.lock"])
    file("pipeline", "Garuda pipeline", "pipeline.tar.gz", f"{pipeline}/app",
         run=["/bin/sh", "-c", f"printf '%s\\n' '{{dest}}' > '{pipeline}/venv/lib/python3.14/site-packages/ef_pipeline.pth'"])
    file("document-model", "Document injection model", "document-model.tar.gz", f"{pipeline}/models")
    file("web-model", "Web injection model", "web-model.tar.gz", f"{pipeline}/web_models")
    file("browser", "Chromium headless shell", "browsers.tar.gz", f"{pipeline}/browsers",
         when={"browser": "install"})
    if (bundle / "LibreOffice.dmg").is_file():
        file("libreoffice", "LibreOffice", "LibreOffice.dmg", "/Applications", when={"office": "install"})
    file("chrome-extension", "Garuda for Chrome", "extension.tar.gz", f"{install}/chrome")
    file("ollama", "Ollama", "Ollama-darwin.zip", f"{install}/ollama", when={"ollama": "yes"})
    for id, model, size in (("qllm-9b", "qwen3.5:9b", 6600), ("qllm-4b", "qwen3.5:4b", 3400),
                            ("pllm-27b", "qwen3.8:27b", 18000)):
        fact = "pmodel" if id.startswith("pllm") else "qmodel"
        component(id, model, model=model, source="Ollama registry", size_mb=size, when={fact: model})

    manifest = {"release": release, "arch": arch, "extension_id": extension_id,
                "extension_unpacked": True, "components": components}
    (bundle / "manifest.json").write_text(json.dumps(manifest, indent=2) + "\n")


if __name__ == "__main__":
    main()
