#!/usr/bin/env bash
# Checks the packages of a release before they are put into the draft:
#   check-release.sh DIR TAG
# Every platform must be there with a valid checksum, and every program must
# contain the tag, which it shows as its version and compares with newer ones.
set -euo pipefail

dir="$(cd "$1" && pwd)"
tag="$2"

packages=(
  "lapiSwitch-${tag}-windows-x64.zip"
  "lapiSwitch-${tag}-windows-arm64.zip"
  "lapiSwitch-${tag}-linux-x64.tar.gz"
  "lapiSwitch-${tag}-linux-arm64.tar.gz"
  "lapiSwitch-${tag}-macos-universal.tar.gz"
)

cd "${dir}"
expected="$(for package in "${packages[@]}"; do printf '%s\n' "${package}" "${package}.sha256"; done | LC_ALL=C sort)"
found="$(find . -mindepth 1 -maxdepth 1 | sed 's|^\./||' | LC_ALL=C sort)"
if [[ "${found}" != "${expected}" ]]; then
  echo "::error::The release files differ from the expected ones (< expected, > found)."
  diff <(echo "${expected}") <(echo "${found}") || true
  exit 1
fi

work="$(mktemp -d)"
trap 'rm -rf "${work}"' EXIT
for package in "${packages[@]}"; do
  sha256sum --check --strict "${package}.sha256"
  # The checksum file must name this package, not only some valid file.
  grep -qF "${package}" "${package}.sha256"

  mkdir "${work}/${package}"
  root="${work}/${package}/${package%.tar.gz}"
  case "${package}" in
    *.zip)
      unzip -q "${package}" -d "${work}/${package}"
      root="${work}/${package}"
      program="${root}/lapiSwitch.exe"
      ;;
    *-macos-*)
      tar -xzf "${package}" -C "${work}/${package}"
      program="${root}/lapiSwitch.app/Contents/MacOS/lapiSwitch"
      ;;
    *)
      tar -xzf "${package}" -C "${work}/${package}"
      program="${root}/lapiSwitch"
      ;;
  esac

  for file in "${program}" "${root}/README.md" "${root}/LICENSE"; do
    if [[ ! -s "${file}" ]]; then
      echo "::error::${package} lacks ${file#"${root}"/}."
      exit 1
    fi
  done
  if [[ "${package}" != *.zip && ! -x "${program}" ]]; then
    echo "::error::The program in ${package} is not executable."
    exit 1
  fi
  if ! grep -qaF "${tag}" "${program}"; then
    echo "::error::The program in ${package} does not contain the version ${tag}."
    exit 1
  fi
done
echo "All ${#packages[@]} packages of ${tag} are complete."
