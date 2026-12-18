# TicorawKit (macOS / Apple Photos / QuickLook)

`TicorawKit` wraps `ticoraw-capi` (`TR_ABI_VERSION 2`) as a Swift Package for macOS and iOS apps.

## Building `Ticoraw.xcframework`

On macOS with Xcode and Rust (`aarch64-apple-darwin`, `x86_64-apple-darwin`):

```sh
./packaging/apple/scripts/build-xcframework.sh
```

## Integration patterns

- **Finder QuickLook (`QLThumbnailProvider` / `QLPreviewProvider`)**: call `Ticoraw.extractPreview(nef:)` — returns the embedded camera JPEG on SDR NEFs without decoding raw pixels, or renders a half-size sRGB JPEG on HLG NEFs.
- **Core Image / `CIRAWFilter` (Pixelmator Pro, Photomator, Nitro, Acorn)**: call `Ticoraw.bridgeToDng(nef:originalFileName:)` and pass the resulting `Data` to `CIRAWFilter(imageData:)`.
- **Apple Photos automated SD-card ingest**: run `ticoraw convert --recursive /Volumes/NIKON/DCIM -o ~/Pictures/DNG` from a macOS Shortcut or Folder Action, then import the resulting DNGs into Apple Photos.
