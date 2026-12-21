# Builds Mallard's Linux package on Debian 12 (bookworm, glibc 2.36), so it runs
# on most current distributions. build-on-host.sh builds it from the repository root.
FROM rust:1.100-bookworm
RUN apt-get update && apt-get install -y --no-install-recommends \
      build-essential pkg-config cmake clang \
      libxcb1-dev libxkbcommon-dev libxkbcommon-x11-dev libwayland-dev libvulkan-dev \
      libfontconfig1-dev libfreetype-dev libssl-dev \
    && rm -rf /var/lib/apt/lists/*
# Install the toolchain rust-toolchain.toml names, so builds don't download it each time.
COPY rust/mallard/rust-toolchain.toml /toolchain/
RUN cd /toolchain && rustup toolchain install
WORKDIR /src/rust/mallard/desktop
CMD ["./release.sh", "--dry-run"]
