"""Dataset and training tools for the web and paste injection classifier (D95, WEB-CLASSIFIER-DATASET.md).

Not part of the wallet's pipeline: nothing under `pipeline/` imports this package, so the
sandboxed `python -I -m pipeline.serve` never loads it. It imports the pipeline's own reader
code so the dataset sees exactly the lines and text the wallet will score.
"""
