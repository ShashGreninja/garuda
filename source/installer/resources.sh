#!/usr/bin/env bash
# Root-only temporary swap. No fstab changes and no use of existing swap files.
set -euo pipefail

memory_kib() {
  awk -v field="$1:" '$1 == field { print $2; exit }' /proc/meminfo
}

swap_used_kib() {
  awk -v file="$1" '$1 == file { print $4; exit }' /proc/swaps
}

can_start_swap() {
  [[ $1 -lt 6291456 && $2 -lt 3145728 && $3 -lt 524288 && $4 -ge $((1024 + $5)) ]]
}

can_release_swap() {
  [[ $1 -le ${3:-262144} && $2 -ge $(($1 + 786432)) ]]
}

start() {
  local available total swap free dir file
  total=$(memory_kib MemTotal)
  available=$(memory_kib MemAvailable)
  swap=$(memory_kib SwapTotal)
  [[ -n $total && -n $available && -n $swap ]] || return 0
  # Swap files on other filesystems may require filesystem-specific allocation.
  [[ $(stat -f -c %T /var/tmp) == ext2/ext3 ]] || return 0
  free=$(df -Pm /var/tmp | awk 'NR == 2 {print $4}')
  [[ -n $free ]] && can_start_swap "$total" "$available" "$swap" "$free" "$1" || return 0
  for tool in fallocate mkswap swapon swapoff timeout; do command -v "$tool" >/dev/null || return 0; done
  dir=$(mktemp -d /var/tmp/garuda-swap.XXXXXXXX)
  file=$dir/swapfile
  umask 077
  if fallocate -l 1G "$file" &&
     mkswap "$file" >/dev/null && swapon --priority -10 "$file"; then
    printf '%s\n' "$file"
  else
    if [[ -z $(swap_used_kib "$file") ]]; then
      rm -f -- "$file"
      rmdir -- "$dir"
    else
      printf '%s\n' "$file"
    fi
  fi
}

cleanup() {
  local file=$1 max_paged_kib=${2:-262144} dir used available
  [[ $file =~ ^/var/tmp/garuda-swap\.[[:alnum:]]{8}/swapfile$ ]] || return 1
  dir=${file%/*}
  [[ ! -L $dir && -d $dir && $(stat -c '%u:%a' -- "$dir") == 0:700 ]] || return 1
  [[ ! -L $file && -f $file && $(stat -c '%u:%a:%h' -- "$file") == 0:600:1 ]] || return 1
  used=$(swap_used_kib "$file")
  if [[ -n $used ]]; then
    available=$(memory_kib MemAvailable)
    # Avoid forcing a VM to page hundreds of MiB back into RAM during shutdown.
    [[ -n $available ]] && can_release_swap "$used" "$available" "$max_paged_kib" || return 75
    timeout -k 2s 15s swapoff "$file" || return 75
    [[ -z $(swap_used_kib "$file") ]] || return 75
  fi
  rm -- "$file"
  rmdir -- "$dir"
}

hold() {
  held_swap=$(start "$1")
  if [[ -n $held_swap ]]; then
    trap 'flock -w 2 9 && cleanup "$held_swap" || exit 75' EXIT
    trap 'exit 130' INT
    trap 'exit 143' TERM
  fi
  flock -u 9
  printf '%s\n' "$held_swap"
  # The builder closes this pipe on exit. Keep the original privilege for cleanup.
  IFS= read -r _ || true
}

if [[ ${BASH_SOURCE[0]:-} == "$0" || $0 == garuda-swap ]]; then
  [[ $EUID -eq 0 && $# -eq 2 ]] || exit 1
  exec 9>/run/garuda-swap.lock
  flock -w 2 9 || exit 75
  case $1 in
    start) [[ $2 =~ ^[0-9]+$ ]] && start "$2" ;;
    hold) [[ $2 =~ ^[0-9]+$ ]] && hold "$2" ;;
    cleanup-auto) cleanup "$2" ;;
    cleanup) cleanup "$2" 1048576 ;;
    *) exit 1 ;;
  esac
fi
