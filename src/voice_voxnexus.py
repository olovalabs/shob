import sys
import wave
from pathlib import Path

import numpy as np
import sherpa_onnx

model = Path(sys.argv[1])
with wave.open(sys.argv[2], "rb") as wav:
    samples = np.frombuffer(wav.readframes(wav.getnframes()), dtype="<i2").astype(np.float32) / 32768.0
recognizer = sherpa_onnx.OfflineRecognizer.from_transducer(
    tokens=str(model / "tokens.txt"),
    encoder=str(model / "encoder.onnx"),
    decoder=str(model / "decoder.onnx"),
    joiner=str(model / "joiner.onnx"),
    sample_rate=16000,
    feature_dim=80,
    num_threads=2,
    provider="cpu",
    decoding_method="modified_beam_search",
    max_active_paths=4,
)
stream = recognizer.create_stream()
stream.accept_waveform(16000, samples)
recognizer.decode_stream(stream)
print(stream.result.text)
