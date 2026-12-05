FROM rust:1.91-slim-bookworm AS build
WORKDIR /src
# Build dependencies first so source-only commits reuse the cached layer.
COPY Cargo.toml Cargo.lock ./
RUN mkdir src && echo 'fn main() {}' > src/main.rs && cp src/main.rs src/graphql_main.rs && touch src/lib.rs \
    && cargo build --release --locked && rm -rf src
COPY src ./src
RUN touch src/main.rs src/graphql_main.rs src/lib.rs && cargo build --release --locked

FROM debian:bookworm-slim
RUN useradd -u 1000 -M app
COPY --from=build /src/target/release/indexer-daemon /src/target/release/indexer-graphql /usr/local/bin/
USER 1000
ENV LISTEN_ADDR=0.0.0.0:3000
EXPOSE 3000
CMD ["indexer-daemon"]
