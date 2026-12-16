#include <cuda_runtime.h>

#define BANDS 40
#define TAU 6.283185307179586f

/* Host tables live in design.rs. Indexing uses frames, not samples. */
enum control {
	RATE, BYPASS, INPUT, OUTPUT, WIDTH, MONO, TRANSIENT, SHARP,
	SUB, LEVEL, EXCITE, PRESENCE, CAP, RECOVER, TRACK,
	MUSIC_EQ, MUSIC_TRACK, MUSIC_SLEW, BASS_RESERVE, BASS_RELEASE, DETAIL,
	EQ_PERSISTENCE, ACTIVITY_TRACK, DIALOGUE, CLARITY, OADEC_SCENE,
	STATIC_CONTOUR, HOLD, MATCH_LOUDNESS, POWER_RATE, GAIN_RATE,
	K_B0, K_B1, K_B2, K_A1, K_A2, RLB_K, RLB_R, RLB_SCALE, DYNAMICS,
};

enum { BAND_STATE = 7, BAND_CONTROLS = 7 };

static __device__ float unit(float x)
{
	return fminf(1.f, fmaxf(0.f, x));
}

static __device__ float smooth(float x)
{
	x = unit(x);
	return x * x * (3.f - 2.f * x);
}

static __device__ float2 mul(float2 a, float m)
{
	return make_float2(a.x * m, a.y * m);
}

static __device__ float2 add(float2 a, float2 b)
{
	return make_float2(a.x + b.x, a.y + b.y);
}

static __device__ float2 cmul(float2 a, float2 b)
{
	return make_float2(a.x * b.x - a.y * b.y, a.x * b.y + a.y * b.x);
}

static __device__ float power(float2 a)
{
	return a.x * a.x + a.y * a.y;
}

/* The last quarter is new. Only its own thread writes a given history cell. */
extern "C" __global__ void frame(const float2 *in, float2 *history,
				float *time, const float *win,
				const unsigned *tick, unsigned n)
{
	unsigned i = blockIdx.x * blockDim.x + threadIdx.x;
	unsigned h = n / 4;
	unsigned pos = (i + ((*tick + 1) & 3) * h) & (n - 1);

	if (i >= n)
		return;
	float2 x = history[pos];

	if (i >= 3 * h) {
		x = in[i - 3 * h];
		history[pos] = x;
	}
	time[i] = x.x * win[i];
	time[n + i] = x.y * win[i];
}

/* Linked stereo RMS and positive spectral flux, one warp per ERB band. */
extern "C" __global__ void measure(const float2 *spec, float *bands,
				  const unsigned *edges, const float *p,
				  unsigned n)
{
	unsigned b = blockIdx.x;
	unsigned bins = n / 2 + 1;
	float e = 0.f;

	for (unsigned i = edges[b] + threadIdx.x; i < edges[b + 1]; i += 32)
		e += power(spec[i]) + power(spec[i + bins]);
	for (int stride = 16; stride; stride >>= 1)
		e += __shfl_down_sync(0xffffffff, e, stride);
	if (threadIdx.x)
		return;
	float *s = bands + BAND_STATE * b;
	float rms = sqrtf(e / 0.375f) * p[INPUT] / n;
	float onset = unit((rms - s[0]) / (rms + 0.0001f));
	float db = 20.f * log10f(rms + 1.e-9f);
	float lift = unit((db + 76.f) / 20.f) *
		     fminf(6.f, fmaxf(0.f, -32.f - db) * 0.22f);
	float gain = (lift - fmaxf(db + 18.f, 0.f) * 0.45f) * p[LEVEL];
	const float *row = p + DYNAMICS + BAND_CONTROLS * b;

	gain += row[4] - fmaxf(0.f, db - row[0]) * row[1];
	s[0] += (rms - s[0]) * p[TRACK];
	s[1] += (gain - s[1]) * (gain < s[1] ? row[2] : row[3]);
	s[2] = onset;
	s[3] = p[STATIC_CONTOUR] ? 0.5f : unit((db + 45.f) / 26.f);
	if (p[MUSIC_EQ] > 0.f || (p[CLARITY] > 0.f && !p[STATIC_CONTOUR]))
		s[4] += (rms * rms - s[4]) * p[MUSIC_TRACK];
	if (p[EQ_PERSISTENCE] > 0.f)
		s[6] += (smooth((db + 65.f) / 18.f) - s[6]) * p[ACTIVITY_TRACK];
}

static __device__ float clarity_curve(float hz, float clarity, float hot)
{
	float upper = smooth((hz - 2000.f) / 3700.f);
	float air = smooth((hz - 900.f) / 1800.f) *
		    smooth((15000.f - hz) / 4500.f);
	float lift = clarity * (7.6f - 2.5f * hot);
	return lift * smooth((hz - 165.f) / 230.f) * (1.f - 0.52f * upper)
	       + 2.5f * clarity * (1.f - hot) * air;
}

/* A single warp estimates the track's spectral balance. Weight by activity,
 * so a missing instrument never calls for a large boost in an empty band.
 * The bass compressor and sub synthesis retain their own contour. */
extern "C" __global__ void music_balance(float *bands, const float *p)
{
	if (p[MUSIC_EQ] == 0.f && p[CLARITY] == 0.f)
		return;
	/* Keep the settled contour of a full mix at all listening levels.
	 * Avoid the initial gain ramp and any history from a louder passage. */
	if (p[STATIC_CONTOUR] && p[MUSIC_EQ] == 0.f) {
		for (int b = threadIdx.x; b < BANDS; b += 32) {
			float hz = p[DYNAMICS + BAND_CONTROLS * b + 5];
			bands[BAND_STATE * b + 5] = clarity_curve(hz, p[CLARITY], 1.f);
		}
		return;
	}
	float diff[2] = {}, weight[2] = {};
	float total = 0.f, sum = 0.f, energy = 0.f;
	for (int j = 0; j < 2; ++j) {
		int b = threadIdx.x + 32 * j;
		if (b >= BANDS)
			continue;
		const float *row = p + DYNAMICS + BAND_CONTROLS * b;
		float slow = bands[BAND_STATE * b + 4];
		energy += slow * smooth((row[5] - 210.f) / 150.f);
		float db = 10.f * log10f(slow + 1.e-14f);
		float hz = row[5];
		weight[j] = smooth((db + 68.f) / 22.f) *
			    smooth((hz - 200.f) / 170.f) *
			    smooth((20000.f - hz) / 4000.f);
		/* A short, bright percussion hit can dominate the slow energy
		 * average long after it ends. Require activity over time before
		 * allowing a new band to move the spectral reference. */
		float active = smooth((bands[BAND_STATE * b + 6] - 0.25f) / 0.38f);
		weight[j] *= 1.f - p[EQ_PERSISTENCE] * (1.f - active);
		diff[j] = row[6] - db;
		total += weight[j];
		sum += weight[j] * diff[j];
	}
	for (int stride = 16; stride; stride >>= 1) {
		sum += __shfl_xor_sync(0xffffffff, sum, stride);
		total += __shfl_xor_sync(0xffffffff, total, stride);
		energy += __shfl_xor_sync(0xffffffff, energy, stride);
	}
	float mean = sum / fmaxf(0.001f, total);
	float strength = p[MUSIC_EQ] * smooth((total - 2.f) / 5.f);
	/* Measure the sustained mid/treble spectrum before EQ. A kick alone
	 * must not duck the vocals. Back off on already forward mixes. */
	float hot = p[STATIC_CONTOUR] ? 1.f :
		smooth((10.f * log10f(energy + 1.e-14f) + 39.f) / 15.f);
	for (int j = 0; j < 2; ++j) {
		int b = threadIdx.x + 32 * j;
		if (b >= BANDS)
			continue;
		float *correction = bands + BAND_STATE * b + 5;
		float error = fmaxf(-8.f, fminf(8.f, diff[j] - mean));
		float goal = strength * error * weight[j];
		float hz = p[DYNAMICS + BAND_CONTROLS * b + 5];
		goal += clarity_curve(hz, p[CLARITY], hot);
		*correction += (goal - *correction) * p[MUSIC_SLEW];
	}
}

/* Slow power statistics stabilize the spatial mask around vocal onsets. */
static __device__ float width(float2 l, float2 r, float *s, float hz,
			      float spacing, const float *p, float &gain)
{
	float m = p[TRACK];
	float ll = power(l), rr = power(r);
	float lr = l.x * r.x + l.y * r.y;

	s[0] += m * (ll - s[0]);
	s[1] += m * (rr - s[1]);
	s[2] += m * (lr - s[2]);
	float coherence = s[2] * rsqrtf(s[0] * s[1] + 1.e-20f);
	float balance = 2.f * sqrtf(ll * rr) / (ll + rr + 1.e-16f);
	float center = smooth(coherence) * smooth(balance);
	/* Cover the Hann main lobe even with coarse low-latency bins. */
	float locked = p[MONO] > 0.f ?
		smooth((hz - p[MONO] - spacing) / p[MONO]) : 1.f;
	float safe = (1.f - center) * unit(1.f + coherence);

	float factor = 1.f + (p[WIDTH] - 1.f) * safe;
	if (p[DETAIL] > 0.f) {
		/* Estimate the side share from smoothed L/R power and covariance.
		 * Only help an audible side component masked by a stronger center.
		 * Leave mono, hard-panned and anti-phase content alone. */
		float sum = s[0] + s[1];
		float share = 0.5f - s[2] / (sum + 1.e-18f);
		float mask = smooth((share - 0.001f) / 0.015f) *
			     smooth((0.42f - share) / 0.25f);
		float range = smooth((hz - 280.f) / 450.f) *
			      smooth((9700.f - hz) / 3100.f);
		float active = p[STATIC_CONTOUR] ? 1.f :
			smooth(sum * spacing * spacing / (p[RATE] * p[RATE] * 1.e-6f));
		factor += 0.23f * p[DETAIL] * mask * range * active;
	}
	if (p[CLARITY] > 0.f) {
		/* Expand existing midrange differences. Taper on negative
		 * correlation and leave a mono center and low bass intact. */
		float range = smooth((hz - 150.f) / 185.f) *
			      (1.f - 0.31f * smooth((hz - 950.f) / 1300.f));
		float lift = 4.6f * p[CLARITY] * range * smooth(1.f + coherence);
		factor *= exp2f(lift / 6.0206f);
	}
	if (p[OADEC_SCENE] > 0.f && factor > 1.f) {
		/* Expanding a hard pan creates an inverted copy in the quiet
		 * ear. Back off the extra width as one channel dominates.
		 * Reuse the 45 ms power estimates so single transients don't
		 * pull a wide mix inward. Keep the bass transition untouched. */
		float sum = s[0] + s[1] + 1.e-18f;
		float imbalance = fabsf(s[0] - s[1]) / sum;
		float pan = smooth((imbalance - 0.80f) / 0.19f);
		float range = smooth((hz - 200.f) / 250.f);
		float trim = 0.78f * p[OADEC_SCENE] * pan * range;
		if (trim > 0.f) {
			/* Match estimated stereo power across the width change.
			 * Only compensate bins that are still panned. */
			float old = factor;
			factor -= (factor - 1.f) * trim;
			float mid = sum + 2.f * s[2];
			float side = sum - 2.f * s[2];
			float ratio = (mid + side * old * old) /
				      (mid + side * factor * factor);
			gain *= 1.f + (1.f - smooth(balance)) *
				fminf(sqrtf(ratio) - 1.f, 0.36f);
		}
	}
	return locked * factor;
}

/* Speech-band center focus, not source separation. Reuse the smoothed
 * L/R power and covariance from width(). The cross term normalized by
 * total energy falls off for diffuse, panned and out-of-phase signals.
 * Fade at the noise floor and on loud bands, and exclude deep bass and
 * sibilance. All gains act on the existing mid/side components only. */
static __device__ float dialogue_mask(float hz, const float *stats,
				     const float *band)
{
	float center = 2.f * stats[2] / (stats[0] + stats[1] + 1.e-18f);
	float focus = smooth((center - 0.2f) / 0.6f);
	float range = smooth((hz - 180.f) / 270.f) *
		      smooth((5300.f - hz) / 1900.f);
	float activity = smooth((band[0] - 0.0008f) / 0.0042f) *
			 smooth((0.25f - band[0]) / 0.17f);
	return focus * range * activity;
}

static __device__ float gain_at(float hz, const float *row,
				const float *bands, const float *p)
{
	int b = (int)row[4];
	int next = min(BANDS - 1, max(0, b + (row[5] > 0.f ? 1 : -1)));
	float t = fabsf(row[5]);
	const float *s = bands + BAND_STATE * b;
	const float *adjacent = bands + BAND_STATE * next;
	float gain = s[1] + t * (adjacent[1] - s[1]);
	if (p[MUSIC_EQ] > 0.f || p[CLARITY] > 0.f)
		gain += s[5] + t * (adjacent[5] - s[5]);
	float attacks = s[2] * p[TRANSIENT];
	float crisp = smooth(hz / 3000.f);
	float contour = smooth((hz - 1800.f) / 1500.f) *
			smooth((10400.f - hz) / 2400.f);

	/* A hot upper band loses its presence boost before adding attacks. */
	gain += contour * (p[PRESENCE] - fmaxf(0.f, p[PRESENCE]) *
			   1.4f * s[3]);
	gain += 4.f * attacks * (1.f - crisp + p[SHARP] * crisp) *
		(1.f - 0.85f * crisp * s[3]) * smooth((15000.f - hz) / 5000.f);
	return exp2f(gain / 6.0206f) * p[INPUT];
}

extern "C" __global__ void shape(const float2 *src, float2 *out,
				float *stats, const float *bands,
				const float *table, const float *p, unsigned n)
{
	unsigned i = blockIdx.x * blockDim.x + threadIdx.x;
	unsigned bins = n / 2 + 1;

	if (i >= bins)
		return;
	float2 l = src[i], r = src[i + bins];
	float hz = i * p[RATE] / n;
	const float *row = table + 6 * i;

	if (!p[BYPASS]) {
		float g = 0.5f * gain_at(hz, row, bands, p);
		float spread = width(l, r, stats + 3 * i, hz, p[RATE] / n, p, g);

		l = mul(l, row[0]);
		r = mul(r, row[1]);
		float2 mid = mul(add(l, r), g * row[2]);
		float2 side = mul(add(l, mul(r, -1.f)), g * row[3] * spread);

		if (p[DIALOGUE] > 0.f) {
			const float *band = bands + BAND_STATE * (int)row[4];
			float amount = p[DIALOGUE] * dialogue_mask(hz, stats + 3 * i, band);
			mid = mul(mid, exp2f(3.5f * amount / 6.0206f));
			side = mul(side, exp2f(-2.5f * amount / 6.0206f));
		}
		l = add(mid, side);
		r = add(mid, mul(side, -1.f));
	}
	out[i] = l;
	out[i + bins] = r;

	/* The polynomial source dies before Fs/6. Even the third-order
	 * product stays below Nyquist in the periodic analysis frame.
	 */
	float band = smooth((hz - 80.f) / 220.f) *
		     smooth((0.15f * p[RATE] - hz) / (0.04f * p[RATE]));

	out[i + 2 * bins] = mul(l, band);
	out[i + 3 * bins] = mul(r, band);
}

/* Reconstruct the post-EQ mono bass waveform over the middle half of
 * the existing analysis window. Keeping complex phase lets two bass
 * notes reinforce or cancel. A square-root Hann taper de-emphasizes
 * the edges, where neighboring frames contribute most of the signal.
 * No extra audio buffering or FFT plan is needed. */
extern "C" __global__ void bass_headroom(float2 *spec, float *state,
					const float *p, unsigned n)
{
	float spacing = p[RATE] / n;
	if (p[BYPASS] || p[BASS_RESERVE] <= 0.f || spacing > 95.f)
		return;
	unsigned i = threadIdx.x, bins = n / 2 + 1;
	unsigned count = min(bins, (unsigned)ceilf(300.f / spacing));
	float phase = TAU * (0.25f + (i + 0.5f) / 512.f);
	float sn, cs;
	__sincosf(phase, &sn, &cs);
	float2 step = make_float2(cs, sn), z = step;
	float v = 0.5f * (spec[0].x + spec[bins].x);
	for (unsigned k = 1; k < count; ++k) {
		float2 x = add(spec[k], spec[bins + k]);
		float w = smooth((300.f - k * spacing) / 140.f);
		v += (x.x * z.x - x.y * z.y) * w;
		z = cmul(z, step);
	}
	float peak = fabsf(v) * rsqrtf(0.5f * (1.f - cs)) / n;
	__shared__ float maxima[8];
	for (int stride = 16; stride; stride >>= 1)
		peak = fmaxf(peak, __shfl_xor_sync(0xffffffff, peak, stride));
	if ((i & 31) == 0)
		maxima[i >> 5] = peak;
	__syncthreads();

	__shared__ float cut;
	if (i == 0) {
		for (int j = 1; j < 8; ++j)
			peak = fmaxf(peak, maxima[j]);
		/* Leave room for the octave divider and the rest of the mix.
		 * A 2 dB knee and overlap-add smooth the attack. Cap cuts at 6 dB. */
		float ratio = peak * p[OUTPUT] / (0.90f * p[CAP]);
		float db = 20.f * log10f(fmaxf(ratio, 1.e-8f));
		float knee = fmaxf(db + 1.f, 0.f);
		float goal = fminf(6.f, db > 1.f ? db : 0.25f * knee * knee);
		float held = state[9];
		held = fmaxf(goal, held + p[BASS_RELEASE] * (goal - held));
		state[9] = held;
		cut = p[BASS_RESERVE] * held;
	}
	__syncthreads();
	if (i < count) {
		float w = smooth((300.f - i * spacing) / 140.f);
		float gain = exp2f(-cut * w / 6.0206f);
		for (unsigned c = 0; c < 4; ++c)
			spec[i + c * bins] = mul(spec[i + c * bins], gain);
	}
}

static __device__ float excite(const float *x, unsigned i, unsigned n)
{
	float a = x[i] / n;
	float prev = x[(i + n - 2) & (n - 1)] / n;

	/* Difference of squares removes DC from even harmonics. */
	return 0.25f * (a * a - prev * prev) + 0.13f * a * a * a;
}

extern "C" __global__ void synthesize(const float *time, float *overlap,
				     float *block, const float *win,
				     const float *p, unsigned n)
{
	unsigned t = blockIdx.x * blockDim.x + threadIdx.x;
	unsigned h = n / 4;
	unsigned c = t / h;
	unsigned i = t % h;

	if (t >= 2 * h)
		return;
	time += c * n;
	overlap += c * n;
	block += c * 2 * h;
	for (unsigned j = 0; j < 4; ++j) {
		unsigned k = j * h + i;
		float s = time[k] / n;

		if (!p[BYPASS] && p[EXCITE] > 0.f)
			s += p[EXCITE] * excite(time + 2 * n, k, n);
		/* Four shifted squared Hann windows sum to 3/2. */
		s = s * win[k] * (2.f / 3.f);
		if (j < 3)
			s += overlap[k];
		if (j)
			overlap[k - h] = s;
		else
			block[i] = s;
	}
	block[i + h] = 0.f;
}

/* A continuous octave divider does not depend on STFT bin resolution.
 * Track positive crossings of the bass band, rejecting out-of-range
 * periods, and slew both pitch and amplitude between crossings.
 */
extern "C" __global__ void tactile(float *block, float *s,
				  const float *p, unsigned h)
{
	if (p[BYPASS] || p[SUB] == 0.f)
		return;
	float fs = p[RATE];
	float a = 1.f - expf(-TAU * 145.f / fs);
	float b = 1.f - expf(-TAU * 52.f / fs);
	float lo = s[0], band = s[1], dc = s[2], count = s[3];
	float freq = s[4], phase = s[5], amp = s[6], level = s[7];

	for (unsigned i = 0; i < h; ++i) {
		float mid = (block[i] + block[i + 2 * h]) * 0.5f;
		float old = band - dc;

		lo += a * (mid - lo);
		band += a * (lo - band);
		dc += b * (band - dc);
		count += 1.f;
		if (old <= 0.f && band > dc) {
			if (count >= fs / 160.f && count <= fs / 60.f)
				freq = 0.5f * fs / count;
			else
				freq = 0.f;
			count = 0.f;
		}
		level = fmaxf(fabsf(band - dc), level * (1.f - 35.f / fs));
		float target = freq > 0.f && count < fs / 55.f ?
			fminf(0.45f, fmaxf(0.f, level - 0.006f)) : 0.f;

		amp += (target - amp) * (120.f / fs);
		phase += (freq > 0.f ? freq : 45.f) / fs;
		phase -= floorf(phase);
		float sub = amp * p[SUB] * __sinf(TAU * phase);

		block[i] += sub;
		block[i + 2 * h] += sub;
	}
	s[0] = lo;
	s[1] = band;
	s[2] = dc;
	s[3] = count;
	s[4] = freq;
	s[5] = phase;
	s[6] = amp;
	s[7] = level;
}

/* Uniform 2H convolution. Each thread owns its frequency in every slot. */
extern "C" __global__ void convolve(const float2 *x, float2 *history,
				   const float2 *ir, float2 *y,
				   const unsigned *tick, unsigned parts,
				   unsigned h)
{
	unsigned i = blockIdx.x * blockDim.x + threadIdx.x;
	unsigned bins = h + 1;

	if (i >= bins)
		return;
	unsigned slot = tick[1];
	float2 l = make_float2(0.f, 0.f), r = l;

	history[(2 * slot) * bins + i] = x[i];
	history[(2 * slot + 1) * bins + i] = x[i + bins];
	for (unsigned j = 0; j < parts; ++j) {
		const float2 *m = ir + 4 * j * bins + i;
		const float2 *src = history + 2 * slot * bins + i;
		float2 a = src[0], b = src[bins];

		l = add(l, add(cmul(a, m[0]), cmul(b, m[bins])));
		r = add(r, add(cmul(a, m[2 * bins]), cmul(b, m[3 * bins])));
		slot = slot ? slot - 1 : parts - 1;
	}
	y[i] = l;
	y[i + bins] = r;
}

extern "C" __global__ void assemble(const float *block, float2 *tail,
				   float2 *delay, const float *p, unsigned h)
{
	unsigned i = blockIdx.x * blockDim.x + threadIdx.x;

	if (i >= h)
		return;
	float2 a = make_float2(block[i], block[i + 2 * h]);
	float2 b = make_float2(block[i + h], block[i + 3 * h]);
	float g = p[BYPASS] ? 1.f : p[OUTPUT];

	delay[96 + i] = mul(add(a, tail[i]), g / (2 * h));
	tail[i] = b;
}

static __device__ float stereo_peak(float2 v)
{
	return fmaxf(fabsf(v.x), fabsf(v.y));
}

/* Read aligned samples before loudness compensation. Keep both
 * stages of K-weighting out of the signal path. Each channel owns its
 * filter state across hops, including the 64-frame low latency mode. */
static __device__ float weighted_energy(const float2 *src, unsigned channel,
				       unsigned h, float *s, const float *p)
{
	float a = s[0], b = s[1], c = s[2], d = s[3], sum = 0.f;
	for (unsigned i = 0; i < h; ++i) {
		float x = channel ? src[i].y : src[i].x;
		float shelf = p[K_B0] * x + a;
		a = (p[K_B1] * x + b) - p[K_A1] * shelf;
		b = p[K_B2] * x - p[K_A2] * shelf;

		float high = (shelf - p[RLB_R] * c - d) * p[RLB_SCALE];
		float band = c + p[RLB_K] * high;
		c = band + p[RLB_K] * high;
		d += 2.f * p[RLB_K] * band;
		sum += high * high;
	}
	s[0] = a;
	s[1] = b;
	s[2] = c;
	s[3] = d;
	return sum / h;
}

/* Compare the same passage before and after processing, never to a fixed
 * target level. Avoid learning a gain from isolated notes, silence and
 * spatial nulls. The 45 ms input band meters already exist for shaping. */
static __device__ float program_gain(float dry, float wet, float *s, const float *bands,
				    const float *p, unsigned h, bool limiting)
{
	enum { DRY, WET, ACTIVE, QUIET, TRIM };
	float seconds = h / p[RATE];
	if (dry < 1.e-7f) {
		s[QUIET] += h;
		/* Forget a previous song in a gap. Finish before idle skipping. */
		if (s[QUIET] > p[RATE]) {
			s[DRY] = s[WET] = s[ACTIVE] = 0.f;
			s[TRIM] -= fminf(2.f * seconds, fmaxf(-2.f * seconds, s[TRIM]));
		}
		return s[TRIM];
	}
	s[QUIET] = 0.f;
	if (wet < 1.e-7f || wet < dry * 0.03125f || wet > dry * 32.f)
		return s[TRIM];

	float peak = 0.f;
	for (unsigned b = 0; b < BANDS; ++b)
		peak = fmaxf(peak, bands[b * BAND_STATE]);
	unsigned active = 0;
	for (unsigned b = 0; b < BANDS; ++b)
		active += bands[b * BAND_STATE] > peak * 0.02f;
	if (active < 9)
		return s[TRIM];

	s[DRY] += p[POWER_RATE] * (dry - s[DRY]);
	s[WET] += p[POWER_RATE] * (wet - s[WET]);
	s[ACTIVE] = fminf(p[RATE], s[ACTIVE] + h);
	if (s[ACTIVE] < 0.2f * p[RATE])
		return s[TRIM];

	float target = 10.f * log10f(s[DRY] / s[WET]);
	/* Limit the trim, especially on bass-heavy songs, and keep the
	 * meter from chasing gain reduction on hot transients. */
	target = fminf(4.f, fmaxf(-1.35f, target));
	if (limiting)
		target = fminf(target, s[TRIM]);
	float difference = target - s[TRIM];
	if (fabsf(difference) > 0.08f)
		s[TRIM] += fminf(1.5f * seconds, fmaxf(-1.5f * seconds, difference * p[GAIN_RATE]));
	return s[TRIM];
}

extern "C" __global__ void match_loudness(const float2 *history, const unsigned *tick,
					  float2 *delay, float *state, const float *bands,
					  const float *p, unsigned h)
{
	if (p[BYPASS] || !p[MATCH_LOUDNESS])
		return;
	/* frame() wrote slot tick[0]. Overlap-add yields the audio three
	 * hops earlier, still in the next slot. The limiter delay has not
	 * yet been applied. Never change samples in the 96-frame prefix. */
	const float2 *dry = history + ((tick[0] + 1) & 3) * h;
	float2 *wet = delay + 96;
	unsigned i = threadIdx.x;
	__shared__ float energy[4], start, step;
	if (i < 4)
		energy[i] = weighted_energy(i < 2 ? dry : wet, i & 1, h, state + 11 + 4 * i, p);
	__syncthreads();
	if (!i) {
		start = exp2f(state[31] / 6.0206f);
		float db = program_gain(energy[0] + energy[1], energy[2] + energy[3],
					state + 27, bands, p, h, state[8] > 0.001f);
		step = (exp2f(db / 6.0206f) - start) / h;
	}
	__syncthreads();
	for (; i < h; i += blockDim.x)
		wet[i] = mul(wet[i], start + (i + 1) * step);
}

/* History includes 32 guard samples before the 64-frame delayed output. */
extern "C" __global__ void detect(const float2 *delay, const float *fir,
				 float *peaks, unsigned h)
{
	unsigned i = blockIdx.x * blockDim.x + threadIdx.x;

	if (i >= h + 64)
		return;
	float peak = stereo_peak(delay[i + 16]);

	for (unsigned phase = 0; phase < 3; ++phase) {
		float2 sum = make_float2(0.f, 0.f);

		for (unsigned j = 0; j < 32; ++j)
			sum = add(sum, mul(delay[i + 1 + j], fir[32 * phase + j]));
		peak = fmaxf(peak, stereo_peak(sum));
	}
	peaks[i] = peak;
}

extern "C" __global__ void anticipate(const float *peaks, float *target,
				     const float *p, unsigned h)
{
	unsigned i = blockIdx.x * blockDim.x + threadIdx.x;

	if (i >= h)
		return;
	float peak = p[CAP];

	/* Full gain reduction spans the interpolation support. */
	for (unsigned j = 0; j < 33; ++j)
		peak = fmaxf(peak, peaks[i + j]);
	float reduction = 1.f - p[CAP] / peak;

	for (unsigned j = 33; j < 64; ++j) {
		float v = fmaxf(peaks[i + j], p[CAP]);
		float g = (1.f - p[CAP] / v) * ((64 - j) / 32.f);

		reduction = fmaxf(reduction, g);
	}
	target[i] = reduction;
}

extern "C" __global__ void release_gain(float *target, float *state,
				       const float *p, unsigned h)
{
	float reduction = state[8];
	float held = state[10];

	for (unsigned i = 0; i < h; ++i) {
		/* When the safety limiter is active, keep a bass waveform's
		 * peaks from driving the release twice a cycle. Ignore tiny
		 * peak differences due to the fractional sampling phase. */
		if (p[HOLD] > 0.f && target[i] > 0.f && target[i] >= reduction - 0.0001f)
			held = p[HOLD];
		else
			held = fmaxf(0.f, held - 1.f);
		reduction = fmaxf(target[i], held > 0.f ? reduction : reduction * p[RECOVER]);
		target[i] = p[BYPASS] ? 1.f : 1.f - reduction;
	}
	state[8] = reduction;
	state[10] = held;
}

extern "C" __global__ void finish(const float2 *delay, const float *gain,
				 float2 *out, float2 *previous,
				 unsigned *tick, unsigned parts, unsigned h)
{
	unsigned i = blockIdx.x * blockDim.x + threadIdx.x;

	if (i < h)
		out[i] = mul(delay[32 + i], gain[i]);
	if (i < 96)
		previous[i] = delay[h + i];
	if (!i) {
		tick[0] = (tick[0] + 1) & 3;
		tick[1] = tick[1] + 1 == parts ? 0 : tick[1] + 1;
	}
}
