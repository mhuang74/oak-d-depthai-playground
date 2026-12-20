FROM ubuntu:24.04 AS build

ENV DEBIAN_FRONTEND=noninteractive
ENV CARGO_TERM_COLOR=never
ENV LIBCLANG_PATH=/usr/lib/llvm-18/lib
ENV DEPTHAI_RS_CACHE_DIR=/root/.depthai-rs

RUN apt-get update && apt-get install -y --no-install-recommends \
    git curl build-essential clang-18 libclang-18-dev cmake ninja-build \
    pkg-config python3 autoconf automake autoconf-archive libtool \
    libudev-dev libssl-dev nasm libdw-dev libelf-dev zip unzip \
    ca-certificates \
    && rm -rf /var/lib/apt/lists/*

ENV RUSTUP_HOME=/usr/local/rustup
ENV CARGO_HOME=/usr/local/cargo
ENV PATH=/usr/local/cargo/bin:$PATH

RUN curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs \
    | sh -s -- -y --profile minimal --default-toolchain 1.98.0 \
    && rustc --version

WORKDIR /src
COPY Cargo.toml Cargo.lock ./
COPY vendor ./vendor
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,target=/usr/local/cargo/git \
    --mount=type=cache,target=/root/.depthai-rs \
    --mount=type=cache,target=/root/.cache/vcpkg \
    mkdir -p src \
    && printf 'fn main() {}\n' > src/main.rs \
    && cargo build --release --locked

COPY build.rs ./
COPY src ./src
COPY static ./static
ARG OAK3D_COMMIT=unknown
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,target=/usr/local/cargo/git \
    --mount=type=cache,target=/root/.depthai-rs \
    --mount=type=cache,target=/root/.cache/vcpkg \
    cargo test --release --locked \
    && cargo build --release --locked

FROM build AS bundle

RUN mkdir -p /bundle \
    && cp target/release/oak3d /bundle/ \
    && find target/release -maxdepth 1 \( -type f -o -type l \) -name '*.so*' -exec cp -a {} /bundle/ \;

FROM ubuntu:24.04 AS runtime

ENV DEBIAN_FRONTEND=noninteractive
RUN apt-get update && apt-get install -y --no-install-recommends \
    libusb-1.0-0 libudev1 libssl3 libdw1 libelf1 libstdc++6 libgcc-s1 \
    ca-certificates \
    && rm -rf /var/lib/apt/lists/*

COPY --from=bundle /bundle /app
ENV LD_LIBRARY_PATH=/app

ENTRYPOINT ["/app/oak3d"]
