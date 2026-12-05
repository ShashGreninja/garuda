# Sourced by build-bundle.sh. Digests come from the pinned publishers' release listings.

asset_matches() {
    [[ -f $1 && $(shasum -a 256 "$1" | awk '{print $1}') == "$2" ]]
}

# Cache the original archive by its published digest. Each mirror must serve the same bytes.
fetch_release_asset() {
    local cache=$1 dest=$2 name=$3 digest=$4
    shift 4
    local file=$cache/$digest/$name part url
    if ! asset_matches "$file" "$digest"; then
        mkdir -p "$cache/$digest" || return 1
        part=$(mktemp "$cache/$digest/.download.XXXXXXXX") || return 1
        for url in "$@"; do
            printf 'Downloading %s from %s\n' "$name" "$url"
            if curl --fail --silent --show-error --location --retry 2 --connect-timeout 10 \
                --speed-limit 1024 --speed-time 30 \
                --proto '=https' --proto-redir '=https' --output "$part" "$url"; then
                if asset_matches "$part" "$digest"; then
                    mv -f "$part" "$file" || return 1
                    break
                fi
                printf '%s: SHA-256 mismatch from %s\n' "$name" "$url" >&2
            fi
        done
        if [[ -f $part ]]; then
            rm -f "$part"
            printf 'Could not fetch verified %s. Retry or supply a verified assets directory.\n' "$name" >&2
            return 1
        fi
    fi
    cp "$file" "$dest/$name"
}

download_release_assets() {
    local arch=$1 cache=$2 dest=$3 office=$4
    local cpu python_sha foundry_sha tor_sha office_cpu office_sha
    local python_release=https://github.com/astral-sh/python-build-standalone/releases/download/20261201
    local foundry_release=https://github.com/foundry-rs/foundry/releases/download/v1.10.1
    local ollama_release=https://github.com/ollama/ollama/releases/download/v0.40.21
    local office_release=libreoffice/stable/26.8.3/mac
    local tor_release=16.0.3 tor_file
    case $arch in
        arm64)
            cpu=aarch64 office_cpu=aarch64
            python_sha=ade4bddbbe48904b26c1ac6fd2f54e68e6a33c90ff8dc3f2d45e441a8a950937
            foundry_sha=c9b7a341c64bc707d61b020f22370060640a904c6e84324881b3f9fb434b9f88
            tor_sha=0afc78ae11288edd5e5cbb6f3ca45ede0505f275aabd95ccccd620630ee59e28
            office_sha=66524a2350123ab7dfd48c76be86f3e8e371fb2e2acb606cd0e734e9aa455454
            ;;
        amd64)
            cpu=x86_64 office_cpu=x86-64
            python_sha=a64526ad7a225fc47b48b299f537f9abccbc615709c6fa4eb0c4d97d4543af03
            foundry_sha=5d03bb4789491171a6ad67db8283cc613cbff5710dceb1a973c2fc62a82422b7
            tor_sha=57b86966733bc1abf7f2aedaad95a94f4dd79517bdadf9028260f2ac97204a8a
            office_sha=b9d0061af6f447c2aa3a866a11a77d66e56fe1b7cbd7020442ade7a92a3a6f6b
            ;;
        *) printf 'Unsupported asset architecture: %s\n' "$arch" >&2; return 1 ;;
    esac
    tor_file=tor-expert-bundle-macos-$cpu-$tor_release.tar.gz
    fetch_release_asset "$cache" "$dest" python.tar.gz "$python_sha" \
        "$python_release/cpython-3.14.10%2B20261201-$cpu-apple-darwin-install_only.tar.gz"
    fetch_release_asset "$cache" "$dest" foundry.tar.gz "$foundry_sha" \
        "$foundry_release/foundry_v1.10.1_darwin_$arch.tar.gz"
    fetch_release_asset "$cache" "$dest" tor.tar.gz "$tor_sha" \
        "https://dist.torproject.org/torbrowser/$tor_release/$tor_file" \
        "https://archive.torproject.org/tor-package-archive/torbrowser/$tor_release/$tor_file" \
        "https://tor.eff.org/dist/torbrowser/$tor_release/$tor_file"
    fetch_release_asset "$cache" "$dest" Ollama-darwin.zip \
        b5e12ce96e2d391271a1561d03a486b91691e96fd32d232c20d638fcdb509077 \
        "$ollama_release/Ollama-darwin.zip"
    if [[ $office == yes ]]; then
        fetch_release_asset "$cache" "$dest" LibreOffice.dmg "$office_sha" \
            "https://ftp.osuosl.org/pub/tdf/$office_release/$cpu/LibreOffice_26.8.3_MacOS_$office_cpu.dmg" \
            "https://download.documentfoundation.org/$office_release/$cpu/LibreOffice_26.8.3_MacOS_$office_cpu.dmg"
    fi
}

# Tor 16.0.3 can ship invalid ad-hoc Mach-O signatures. Repair only the staged copy of the
# pinned upstream archive. The cache retains the exact original release.
prepare_downloaded_tor() {
    local archive=$1 directory=$2 binary kind
    mkdir "$directory"
    tar -xzf "$archive" -C "$directory"
    find "$directory/tor" -type f -print0 | while IFS= read -r -d '' binary; do
        kind=$(file -b "$binary")
        if [[ $kind == Mach-O* ]] && ! /usr/bin/codesign --verify --strict "$binary" 2>/dev/null; then
            printf 'Repairing Tor code signature for %s\n' "${binary#"$directory/"}"
            /usr/bin/codesign --force --sign - "$binary"
            /usr/bin/codesign --verify --strict "$binary"
        fi
    done
    tar -czf "$archive" -C "$directory" .
}
