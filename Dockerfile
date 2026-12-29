ARG BUILD_PLATFORM=linux/amd64
FROM --platform=${BUILD_PLATFORM} rust:alpine

WORKDIR /workspace
COPY rust-toolchain.toml .
RUN rustup toolchain install

RUN apk update && apk add --no-cache \
    make \
    nasm \
    grub \
    grub-bios \
    mtools \
    xorriso \
    libisoburn

CMD ["make", "build-iso"]
