# A Linux machine in a container, for testing the external agent (/garuda-wallet) against the
# real service install, not demo.sh: systemd runs, setup-engine-user.sh makes the policy-engine
# user and its unit, and the wallet's Landlock sandbox is on (Docker Desktop's kernel has it).
# Nothing is installed at build time; you run the installer yourself in the container.
#
# Build (from the repo root):
#   docker build -f policy-engine/scripts/agent-real/Dockerfile -t garuda-real .
# Run (systemd needs these flags):
#   docker run -d --name garuda-real --privileged --cgroupns=host \
#     -v /sys/fs/cgroup:/sys/fs/cgroup:rw garuda-real
FROM ghcr.io/foundry-rs/foundry:stable AS foundry
FROM ghcr.io/astral-sh/uv:latest AS uv

FROM rust:1-bookworm AS build
COPY . /src
WORKDIR /src/policy-engine
RUN cargo build --release -p policy-engine -p wallet

FROM debian:bookworm
RUN apt-get update \
    && apt-get install -y --no-install-recommends systemd systemd-sysv dbus sudo acl ca-certificates \
       git curl procps less \
    && rm -rf /var/lib/apt/lists/* \
    && rm -f /lib/systemd/system/multi-user.target.wants/getty* \
    && systemctl mask systemd-logind.service getty.target console-getty.service
COPY --from=foundry /usr/local/bin/anvil /usr/local/bin/cast /usr/local/bin/forge /usr/local/bin/
COPY --from=uv /uv /uvx /usr/local/bin/

# Your login account. sudo asks for no password, so the installer runs without one more prompt.
RUN useradd --create-home --uid 1000 --shell /bin/bash me \
    && echo 'me ALL=(ALL) NOPASSWD: ALL' > /etc/sudoers.d/me && chmod 440 /etc/sudoers.d/me
USER me
ENV UV_PYTHON_INSTALL_DIR=/home/me/.python UV_PYTHON=3.14
COPY --chown=me pyproject.toml uv.lock README.md .python-version /home/me/repo/
WORKDIR /home/me/repo
RUN uv sync --frozen --no-install-project --extra cpu
COPY --chown=me . /home/me/repo
COPY --chown=me --from=build /src/policy-engine/target/release/policy-engine \
     /src/policy-engine/target/release/wallet /home/me/repo/policy-engine/target/release/
RUN uv sync --frozen --extra cpu \
    && mkdir -m 700 -p /home/me/.config/wallet /home/me/.foundry/keystores

USER root
STOPSIGNAL SIGRTMIN+3
CMD ["/sbin/init"]
