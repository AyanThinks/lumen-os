# bench

**Status:** implemented

In-OS microbenchmarks that init starts when the kernel command line contains `bench` (`cargo xtask bench`):
- **mode 0, client:** 20 000 `call`s (send, then block for the reply) over a channel to the echo server. Latency is timed with the TSC, which is calibrated against the kernel clock, and reported as p50/p99/mean.
- **mode 1, echo server.**
- **mode 2:** exits at once, so init can time spawn + exit.
