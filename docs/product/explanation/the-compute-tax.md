# The compute tax

Delta compression and encryption both cost CPU time, and the first question an engineer asks is how much of that cost shows up in request latency. This page gives the measured answer, explains where the cost lands and why, and shows how to measure it on your own data.

## The measured numbers

The repository carries a reproducible benchmark harness ([`docs/benchmark/`](https://github.com/beshu-tech/deltaglider_proxy/tree/main/docs/benchmark)) that pushes the same artifact set through four proxy modes against the same S3 backend. The modes are passthrough, delta compression, encryption, and both together.

The numbers below come from one run in December 2026. The client, the proxy, and the MinIO backend ran on one host (14 cores, AMD Ryzen 7 3700X), so no network link limits the measurement. The artifacts were five consecutive Alpine Linux ISO releases, about 60 MB each, which is a realistic versioned-artifact workload. Concurrency was 1, so every number is a single-stream result. Each number is the median of three trials.

| Mode | PUT | Cold GET | Warm GET |
|---|---|---|---|
| Passthrough (baseline) | 121 MB/s | 758 MB/s | 878 MB/s |
| Encryption only | 93 MB/s | 641 MB/s | 548 MB/s |
| Delta compression | 8 MB/s | 68 MB/s | 192 MB/s |
| Compression + encryption | 8 MB/s | 66 MB/s | 197 MB/s |

Because the host has no network link, the table shows what the CPU limits and not what a client sees. A file that the proxy stores whole is limited by the network. A client on a link below about 190 MB/s sees no slowdown on a warm read of a delta object, because the link is slower than the proxy.

## Where the tax lands, and why

The delta tax lands mostly on writes. When a delta-eligible file arrives, the proxy runs xdelta3 at maximum compression against the prefix's reference file. That encode is the expensive step: single-stream upload throughput is about 90% lower, from 121 MB/s to 8 MB/s. A 100 MB artifact that passed through in under one second takes about twelve seconds. The encode is single-threaded per object. Concurrent uploads run their encodes on separate cores, so a CI pipeline that pushes several artifacts in parallel scales across the machine.

This asymmetry is deliberate. A versioned-artifact workload writes each object once, usually from a CI job that nobody watches. The write is the only place where the proxy spends real compute. In exchange, the stored footprint shrinks by whatever your data allows (the [delta compression page](delta-compression.md) explains what compresses well).

Reads, which are the path that a human waits on, pay a smaller tax. A cold read of a delta object must rebuild the original from the reference plus the delta, and the proxy verifies the result against the SHA-256 that it recorded at upload, *before* it sends the first byte. In the measured run a cold read ran at 68 MB/s. Once the prefix's reference is warm in the proxy's cache, a read ran at 192 MB/s. Both are above the speed of most client links.

Encryption costs less than delta compression. AES-256-GCM runs at multiple gigabytes per second on any CPU with hardware AES support. In the measured run, encryption lowered write throughput by about 23%, from 121 MB/s to 93 MB/s. Read throughput varied between trials (a warm read ran between 536 and 654 MB/s), so this run does not give a stable figure for reads. On a real network link, the link is the slower party.

## What pays no tax at all

The file router sends already-compressed formats (images, video, archives of random data) straight to passthrough. Those requests never touch xdelta3 and pay nothing. The tax applies only to files the proxy actually tries to delta-encode.

One caveat: the first request that touches a prefix on a freshly started proxy has to download that prefix's reference file from the backend before it can encode or decode anything. That is a one-time cost per prefix at backend speed; every later request finds the reference in the local cache.

## Measuring it on your own data

Two tools ship with the project:

- The **Compression health** page in the admin UI (`/_/admin/diagnostics/delta-efficiency`) measures the savings side of the trade. It scans a prefix of your real data and reports the compression ratio that the proxy would achieve.
- The benchmark harness in [`docs/benchmark/`](https://github.com/beshu-tech/deltaglider_proxy/tree/main/docs/benchmark) measures the speed side: it runs your artifact set through all four modes and produces the same per-phase report quoted above.

Numbers move with artifact size, similarity, and hardware, so treat the table above as the shape of the trade-off and not as a guarantee. Writes pay once, and reads stay above the speed of most client links.

## Related

- [How delta compression works](delta-compression.md): the mechanism that the write tax pays for
- [About encryption at rest](encryption-at-rest.md): what the encryption modes do
- [DeltaGlider compression vs. S3 Object Versioning](versioning-vs-s3-versioning.md): a different trade-off
