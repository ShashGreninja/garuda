from rapidocr_onnxruntime import RapidOCR
engine = RapidOCR()
print('det_model:', getattr(engine, 'text_detector', None))
import inspect
print('engine file:', inspect.getfile(RapidOCR))
