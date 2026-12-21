# Build with the mallard/ workspace as the context. Cache the native DuckDB build
# across changes to the server and SQL policy.
FROM rust:1-trixie AS build
WORKDIR /src
COPY Cargo.toml Cargo.lock ./
COPY transforms/Cargo.toml transforms/Cargo.toml
COPY server/Cargo.toml server/Cargo.toml
COPY sql/Cargo.toml sql/Cargo.toml
COPY desktop/Cargo.toml desktop/Cargo.toml
COPY client/Cargo.toml client/Cargo.toml
COPY protocol/Cargo.toml protocol/Cargo.toml
COPY harness/Cargo.toml harness/Cargo.toml
COPY bill/Cargo.toml bill/Cargo.toml
COPY sources/Cargo.toml sources/Cargo.toml
RUN mkdir -p transforms/src server/src sql/src desktop/src client/src protocol/src harness/src bill/src sources/src \
  && touch transforms/src/lib.rs server/src/lib.rs sql/src/lib.rs desktop/src/lib.rs client/src/main.rs protocol/src/lib.rs harness/src/lib.rs bill/src/lib.rs sources/src/lib.rs \
  && echo 'fn main() {}' > server/src/main.rs \
  && cargo build --release --locked -p mallard-server \
  && cargo clean --release -p mallard-transforms -p mallard-server -p mallard-sql -p mallard-protocol -p mallard-bill -p mallard-harness -p mallard-sources
COPY bill/src bill/src
COPY harness/src harness/src
COPY sources/src sources/src
COPY protocol/src protocol/src
COPY transforms/src transforms/src
COPY server/src server/src
COPY sql/src sql/src
COPY server/migrations server/migrations
COPY server/extensions.txt server/extensions.txt
RUN cargo build --release --locked -p mallard-server

FROM debian:trixie-slim AS extensions
RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates curl \
  && rm -rf /var/lib/apt/lists/*
COPY server/fetch-extensions.sh server/extensions.txt /fetch/
RUN /fetch/fetch-extensions.sh /extensions

FROM debian:trixie-slim
LABEL org.opencontainers.image.title="mallard-server"
RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates \
  && rm -rf /var/lib/apt/lists/*
RUN useradd --system --uid 10101 mallard && mkdir /lake && install -d -o mallard -g mallard /spill
COPY --from=extensions /extensions /usr/local/lib/duckdb/extensions
COPY --from=build /src/target/release/mallard-server /usr/local/bin/mallard-server
ENV MALLARD_DUCKDB_EXTENSION_DIRECTORY=/usr/local/lib/duckdb/extensions \
    MALLARD_DATA_PATH=/lake
USER mallard
# Check bundled ICU and load the signed extension files as the runtime user.
RUN ["/usr/local/bin/mallard-server", "check-extensions"]
ENTRYPOINT ["/usr/local/bin/mallard-server"]
