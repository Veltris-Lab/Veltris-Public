# LEGACY — not the public mining release. This file belongs to the earlier prototype
# stack or the closed private beta, not to veltris-node and the public testnet.
# To mine VLTR, see docs/testnet/Mine-VLTR.md.
# Veltris node — Linux x86_64 container image.
#
# NOTE: This image builds the CPU binaries (no CUDA). For GPU mining, build
# gpu-miner on a host with the CUDA toolkit (see docs/GPU-Miner-Build.md).
#
# Build:  docker build -f deploy/Dockerfile -t veltris/node:testnet .
# Run:    docker run --rm -p 9700:9700 -p 9800:9800 veltris/node:testnet

# ---- build stage ----
FROM rust:1-bookworm AS build
WORKDIR /src
COPY . .
# CUDA is unavailable in the container; build the CPU fallback.
ENV VELTRIS_DISABLE_CUDA=1
RUN cargo build --release \
    --bin node --bin wallet_gen --bin miner --bin pool --bin faucet

# ---- runtime stage ----
FROM debian:bookworm-slim
RUN useradd -r -u 10001 veltris && mkdir -p /data && chown veltris /data
COPY --from=build /src/target/release/node        /usr/local/bin/node
COPY --from=build /src/target/release/wallet_gen   /usr/local/bin/wallet_gen
COPY --from=build /src/target/release/miner         /usr/local/bin/miner
COPY --from=build /src/target/release/pool          /usr/local/bin/pool
COPY --from=build /src/target/release/faucet        /usr/local/bin/faucet
USER veltris
WORKDIR /data
EXPOSE 9700 9800 9801
# The wallet is generated on first run if absent; mount /data to persist it.
ENTRYPOINT ["/usr/local/bin/node"]
CMD ["--network","testnet","--data","/data","--wallet","/data/wallet.json", \
     "--port","9700","--rpc-port","9800","--explorer-port","9801","--headless"]
