# Linux build and test environment for Rostgres.
#
# Linux is a first-class target, not an afterthought: some backend code paths
# (io_uring asynchronous I/O, for one) only exist there.
#
#   docker build -t rostgres-dev port/docker
#   port/docker/test.sh            # configure, build and run the test suites
FROM rust:1-trixie

RUN apt-get update && apt-get install -y --no-install-recommends \
        bison \
        clang \
        flex \
        libclang-dev \
        libicu-dev \
        libipc-run-perl \
        liblz4-dev \
        libreadline-dev \
        libssl-dev \
        liburing-dev \
        libxml2-dev \
        libxslt1-dev \
        libzstd-dev \
        meson \
        ninja-build \
        perl \
        pkg-config \
        python3 \
        zlib1g-dev \
    && rm -rf /var/lib/apt/lists/*

# Same major.minor as the bindgen used on macOS (Homebrew).
RUN cargo install bindgen-cli --version '^0.73' --locked \
    && rm -rf /usr/local/cargo/registry

# Postgres refuses to run as root.
RUN useradd --create-home --uid 1000 pg \
    && mkdir /work && chown pg:pg /work
USER pg
WORKDIR /work
