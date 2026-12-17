# MediaPipe Selfie Segmentation

Gravecord uses these models from Google for local camera background blur and replacement. They work offline. The wide model takes a 256 × 144 image and the general model takes a 256 × 256 image. Only the selected model runs during an effect.

Both files are unmodified. See the [model card](https://storage.googleapis.com/mediapipe-assets/Model%20Card%20MediaPipe%20Selfie%20Segmentation.pdf), the [MediaPipe source and hashes](https://github.com/google-ai-edge/mediapipe/blob/d94719827cf7103eea9af86968f8112acfba0251/third_party/external_files.bzl#L290-L299) and the included [Apache License 2.0](LICENSE).

| File | SHA-256 |
| --- | --- |
| [selfie_segmentation.tflite](https://storage.googleapis.com/mediapipe-assets/modules/selfie_segmentation/selfie_segmentation.tflite?generation=1782183681393267) | `8d13b7fae74af625c641226813616a2117bd6bca19eb3b75574621fc08557f27` |
| [selfie_segmentation_landscape.tflite](https://storage.googleapis.com/mediapipe-assets/modules/selfie_segmentation/selfie_segmentation_landscape.tflite?generation=1782183688568628) | `4aafe6223bb8dac6fac8ca8ed56852870a33051ef3f6238822d282a109962894` |

An existing model in `GRAVECORD_SEGMENTATION_MODELS`, the `models` folder beside the executable, or the data folder’s `models` directory takes precedence, in that order. If a file cannot be read or parsed, Gravecord tries the next directory.
