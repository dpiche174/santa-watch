FROM rust:1-bookworm AS build
WORKDIR /src
COPY Cargo.toml Cargo.lock ./
COPY crates ./crates
RUN cargo build --release -p santa-cloud

FROM debian:bookworm-slim
RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates && rm -rf /var/lib/apt/lists/* \
    && useradd -r -u 10001 santa
COPY --from=build /src/target/release/santa-cloud /usr/local/bin/santa-cloud
USER santa
ENV PORT=8080
EXPOSE 8080
CMD ["santa-cloud"]
