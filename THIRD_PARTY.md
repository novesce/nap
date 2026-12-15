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

## Music preset

The hybrid preset uses reference points from the balanced intelligent EQ
target in a Samsung headphone configuration. The target shapes NAP's own
adaptive equalizer. Its smoothing, level limits, stereo renderer and bass
processing are independent implementations. NAP contains no phone firmware,
vendor audio libraries or Atmos object decoder.

## Dependencies

The Rust workspace pins crate versions in [Cargo.lock](Cargo.lock). The
CUDA toolkit, NVIDIA driver, PipeWire, libmysofa and optional Qt 6
libraries are installed separately. The optional AMD backend uses external
[ZLUDA](https://github.com/vosen/ZLUDA) and ROCm libraries. NAP does not
bundle these drivers or runtimes.
Their licenses remain with their respective projects.
