"""The chunker lives in the pipeline (the wallet must cut text exactly as training did); this
module re-exports it for the training code."""
from pipeline.injection.chunker import (MAX_TOKENS, MIN_TOKENS, OVERLAP, TARGET, chunk_lines, chunk_text,  # noqa: F401
                                        is_heading, split_long_lines, token_counter)
