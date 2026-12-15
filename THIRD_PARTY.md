# Audio data and credits

## Tactile Spatial

NAP contains a [four-channel spatial impulse](nap-core/assets/tactile-spatial.irs)
derived from the normal-pinna KEMAR measurements by **Bill Gardner and
Keith Martin, MIT Media Laboratory, 1994**. The response uses early
measurements at ±65° azimuth and a band-limited difference filter. NAP adds
that response to a direct signal to preserve centered sound.

The impulse is bundled unchanged from the
[original Tactile Spatial asset](https://github.com/novesce/swift-audio/blob/9387e7586d42ac6d2473f1e4f1090196a23c7538/data/irs/Swift%20Audio%20Tactile%20Spatial.irs).
Its SHA-256 is `80f22dd0c41b5b46234c0aa13be740183300fdd6485be478a90e2d3c8a4adf29`.
See the [KEMAR data notice](nap-core/assets/MIT-KEMAR-data.txt). The build
embeds the file directly from this repository.

## Apex Horizon and nap-atmos

Both paths use the panner and binaural renderer from
[oadec-render 0.14.0 by blast1see](https://github.com/blast1see/oadec/tree/9592dc198e078647ff8e9ea0c5ed90c45185571d/crates/oadec-render)
under [GPL-3.0-only](https://github.com/blast1see/oadec/blob/9592dc198e078647ff8e9ea0c5ed90c45185571d/LICENSE).
Apex Horizon creates its own virtual scene from stereo and uses NAP's
CUDA processing during playback.

The separate [nap-atmos](README.md#local-atmos-files) command links
[oadec-engine 0.14.0](https://github.com/blast1see/oadec/tree/9592dc198e078647ff8e9ea0c5ed90c45185571d/crates/oadec-engine)
and its TrueHD, E-AC-3 and JOC decoders at the same GPL-3.0-only revision.
It decodes the tracks and renders virtual speaker feeds on the CPU.
The CPU path uses oadec's binaural renderer. The CUDA and ZLUDA paths
use [NAP's own convolution kernel](nap-atmos/src/binaural.cu) with
the same ear responses and oadec's LFE gain. For MP4 and Matroska files it invokes
the system `ffprobe` and `ffmpeg` programs to select and extract a stream.
NAP ships no encoded media or FFmpeg binaries.

Both paths embed the same [horizon-hrir.f32le](nap-core/assets/horizon-hrir.f32le)
bank, derived from the normal-pinna KEMAR measurements by **Bill Gardner and Keith Martin,
MIT Media Laboratory, 1994**. See the [data notice](nap-core/assets/MIT-KEMAR-data.txt).
It contains the first 256 stereo samples per direction at 48 kHz, with
a 32-sample taper, interleaved left then right in oadec's 7.1.4 speaker
order excluding LFE. Samples are little-endian 32-bit floats.

To reproduce the bank using libmysofa 1.3.5 and its
`/usr/share/libmysofa/MIT_KEMAR_normal_pinna.sofa`, run from the workspace root.

```bash
mkdir -p bench
NAP_EXPORT_HRIR="$PWD/bench/horizon-hrir.f32le" cargo test --locked -p nap-core --lib kemar_directions -- --ignored
cmp bench/horizon-hrir.f32le nap-core/assets/horizon-hrir.f32le
```

The source SOFA file has SHA-256
`2768ac841213a7ae11d1ea7fd0f25a69b39216102dc5dd913ea6ba0f0dc57e28`.
The embedded bank has SHA-256
`34dc3c0bf28a0bb4aa3f6288afd0c7621b32417d9f41696ef27711a4d24991e8`.

## Music preset

The hybrid preset uses reference points from the balanced intelligent EQ
target in a Samsung headphone configuration. The target shapes NAP's own
adaptive equalizer. Its smoothing, level limits, stereo renderer and bass
processing are independent implementations. NAP contains no phone firmware
or vendor audio libraries. The live Music preset operates on stereo PCM.

## Dependencies

The Rust workspace pins crate versions in [Cargo.lock](Cargo.lock). The
CUDA toolkit, NVIDIA driver, PipeWire, libmysofa and optional Qt 6
libraries are installed separately. The optional AMD backend uses external
[ZLUDA](https://github.com/vosen/ZLUDA) and ROCm libraries. NAP does not
bundle these drivers or runtimes.
Their licenses remain with their respective projects.
