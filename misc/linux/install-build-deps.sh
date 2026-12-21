#!/usr/bin/env bash
# Libraries needed to build lapiSwitch on Debian and Ubuntu.
set -euo pipefail
sudo apt-get -o Acquire::Retries=5 update
sudo apt-get -o Acquire::Retries=5 install -y --no-install-recommends \
  build-essential \
  pkg-config \
  libusb-1.0-0-dev \
  libudev-dev \
  libxkbcommon-dev \
  libxkbcommon-x11-dev \
  libwayland-dev \
  libxcb1-dev \
  libxcb-render0-dev \
  libxcb-shape0-dev \
  libxcb-xfixes0-dev \
  libfontconfig1-dev
