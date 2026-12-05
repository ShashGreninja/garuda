"""The web model: one encoder, a chunk head and a per-line head (D95, WEB-CLASSIFIER-DATASET.md training part).

    chunk head: mean of the token vectors (padding excluded) -> dropout -> linear -> 2 logits
    line head:  per line, the mean of its tokens' vectors -> dropout -> linear -> 1 logit

One forward pass scores the chunk and every line in it, each line read in its full context
(no fragments scored on their own, the v3.3 halving's weak point). Our own module: the encoder
is loaded with `AutoModel` from local files; `trust_remote_code` is never used.
"""
from __future__ import annotations

import torch
from torch import nn


def pool_lines(hidden: torch.Tensor, line_ids: torch.Tensor, n_lines: int) -> tuple[torch.Tensor, torch.Tensor]:
    """hidden [B, T, H], line_ids [B, T] (-1 = belongs to no line) -> ([B, L, H] mean per line, [B, L] token counts)."""
    b, t, h = hidden.shape
    length = max(1, n_lines)
    valid = line_ids >= 0
    flat_index = (line_ids.clamp(min=0) + torch.arange(b, device=hidden.device).unsqueeze(1) * length)[valid]
    sums = torch.zeros(b * length, h, device=hidden.device, dtype=hidden.dtype)
    sums.index_add_(0, flat_index, hidden[valid])
    counts = torch.zeros(b * length, device=hidden.device, dtype=hidden.dtype)
    counts.index_add_(0, flat_index, torch.ones_like(flat_index, dtype=hidden.dtype))
    means = sums / counts.clamp(min=1).unsqueeze(1)
    return means.view(b, length, h), counts.view(b, length)


class LineChunkModel(nn.Module):
    def __init__(self, encoder: nn.Module, hidden_size: int, dropout: float = 0.1):
        super().__init__()
        self.encoder = encoder
        self.chunk_head = nn.Sequential(nn.Dropout(dropout), nn.Linear(hidden_size, 2))
        self.line_head = nn.Sequential(nn.Dropout(dropout), nn.Linear(hidden_size, 1))

    def forward(self, input_ids, attention_mask, line_ids, n_lines: int):
        hidden = self.encoder(input_ids=input_ids, attention_mask=attention_mask).last_hidden_state
        mask = attention_mask.unsqueeze(-1).to(hidden.dtype)
        pooled = (hidden * mask).sum(1) / mask.sum(1).clamp(min=1)
        chunk_logits = self.chunk_head(pooled)
        line_vecs, line_counts = pool_lines(hidden, line_ids, n_lines)
        line_logits = self.line_head(line_vecs).squeeze(-1)
        return chunk_logits, line_logits, line_counts

    @classmethod
    def from_encoder_dir(cls, path, dropout: float = 0.1) -> "LineChunkModel":
        from transformers import AutoModel
        encoder = AutoModel.from_pretrained(str(path), local_files_only=True, attn_implementation="sdpa")
        return cls(encoder, encoder.config.hidden_size, dropout)

    def heads_state(self) -> dict:
        return {k: v for k, v in self.state_dict().items() if not k.startswith("encoder.")}


__all__ = ["LineChunkModel", "pool_lines"]
