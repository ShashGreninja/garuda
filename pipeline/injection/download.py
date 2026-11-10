"""Download the pinned injection classifier into the Hugging Face cache (one time).

    python -m pipeline.injection.download

After this, detection runs offline: detect.py loads with local_files_only.
"""
from huggingface_hub import snapshot_download

from .detect import MODEL, REVISION

if __name__ == "__main__":
    path = snapshot_download(MODEL, revision=REVISION,
                             allow_patterns=["config.json", "model.safetensors", "tokenizer.json",
                                             "tokenizer_config.json", "special_tokens_map.json",
                                             "LICENSE", "NOTICE"])
    print(f"{MODEL}@{REVISION[:8]} -> {path}")
