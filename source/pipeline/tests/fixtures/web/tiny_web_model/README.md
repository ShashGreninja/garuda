A tiny stand-in for the web model (pipeline D104-D106) used by pipeline/tests/web/test_web_model.py:
an 8-word tokenizer and a one-weight-per-token ONNX graph in which only "ignore" scores high.
Built once with the `onnx` package (the `webdata` extra); tests only read it.
