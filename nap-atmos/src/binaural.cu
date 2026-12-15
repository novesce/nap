// One thread per rendered frame. Each block shares the causal 255-frame
// history and the next 128 frames. The padded pitch avoids bank conflicts
// when transposing interleaved 7.1.4 input to one row per speaker.
extern "C" __global__ void binaural(const float *input, const float2 *filters,
                                    float2 *output, int frames, int lfe, double gain) {
    constexpr int taps = 256, channels = 12, history = taps - 1;
    constexpr int block = 128, window = block + history;
    __shared__ float samples[channels][window + 2];
    int start = blockIdx.x * block;
    for (int k = threadIdx.x; k < window * channels; k += block) {
        int source = start * channels + k;
        samples[k % channels][k / channels] =
            source < (frames + history) * channels ? input[source] : 0.f;
    }
    __syncthreads();
    int frame = start + threadIdx.x;
    if (frame >= frames) return;

    int now = threadIdx.x + history;
    float2 mix = {0.f, 0.f};
    for (int ch = 0; ch < channels; ++ch) {
        if (ch == lfe) continue;
        const float2 *h = filters + (ch - (ch > lfe)) * taps;
        // Short independent sums limit rounding error across 2,816 taps.
        float2 sums[4] = {};
        #pragma unroll 8
        for (int k = 0; k < taps; k += 4) {
            #pragma unroll
            for (int r = 0; r < 4; ++r) {
                float x = samples[ch][now - k - r];
                sums[r].x += x * h[k + r].x;
                sums[r].y += x * h[k + r].y;
            }
        }
        mix.x += (sums[0].x + sums[1].x) + (sums[2].x + sums[3].x);
        mix.y += (sums[0].y + sums[1].y) + (sums[2].y + sums[3].y);
    }
    // As in oadec, apply the LFE gain directly to both ears in double.
    double sub = gain * samples[lfe][now];
    output[frame] = make_float2(float(mix.x + sub), float(mix.y + sub));
}
