package zkapi

// ANVIL TEST BUILD ONLY. This file and every "anvil" branch in this tree exist
// on the local `anvil-test` branch in ~/final_product/zkapi_test and are never part of
// the product's client.
//
// The "anvil" network is a local zkAPI deployment on an anvil chain (31337).
// Its deployment changes on every run, so it is read from the private file
// named by ZKAPI_ANVIL_MANIFEST instead of being built in. Every service URL in
// that file must be plain HTTP on a literal loopback IP, so the relaxed rules
// below (plain HTTP, no OA verifier, no CONNECT proxy) can only ever reach this
// machine, and only on chain 31337.

import (
	"encoding/json"
	"errors"
	"io"
	"net"
	"net/url"
	"os"
	"path/filepath"
	"syscall"
)

const (
	AnvilNetwork            = "anvil"
	AnvilChainID     uint64 = 31337
	AnvilManifestEnv        = "ZKAPI_ANVIL_MANIFEST"
)

func IsAnvil(network string) bool { return network == AnvilNetwork }

// LoopbackHTTP reports whether raw is http://<loopback IP>:<port> with at most
// a path: no credentials, query or fragment.
func LoopbackHTTP(raw string) bool {
	u, err := url.Parse(raw)
	if err != nil || u.Scheme != "http" || u.User != nil || u.RawQuery != "" || u.Fragment != "" || u.Port() == "" {
		return false
	}
	ip := net.ParseIP(u.Hostname())
	return ip != nil && ip.IsLoopback()
}

type anvilManifest struct {
	deploymentIdentity
	RPC         string `json:"rpc_url"`
	ServerURL   string `json:"protocol_server_url"`
	IndexerURL  string `json:"indexer_url"`
	PrivacyMode struct {
		InferenceBase string `json:"openrouter_inference_base"`
	} `json:"privacy_mode"`
}

func readAnvilManifest() (anvilManifest, []byte, error) {
	path := os.Getenv(AnvilManifestEnv)
	if path == "" || !filepath.IsAbs(path) {
		return anvilManifest{}, nil, errors.New("the anvil test network needs " + AnvilManifestEnv + " set to the absolute path of the local deployment file")
	}
	info, err := os.Lstat(path)
	if err != nil {
		return anvilManifest{}, nil, errors.New("cannot read the anvil deployment file; is the local stack running?")
	}
	stat, ok := info.Sys().(*syscall.Stat_t)
	if !info.Mode().IsRegular() || info.Mode().Perm()&0o077 != 0 || !ok || int(stat.Uid) != os.Getuid() {
		return anvilManifest{}, nil, errors.New("the anvil deployment file must be a private (0600) regular file you own")
	}
	f, err := os.Open(path)
	if err != nil {
		return anvilManifest{}, nil, errors.New("cannot read the anvil deployment file")
	}
	defer f.Close()
	raw, err := io.ReadAll(io.LimitReader(f, 1<<20+1))
	if err != nil || len(raw) > 1<<20 {
		return anvilManifest{}, nil, errors.New("cannot read the anvil deployment file")
	}
	var m anvilManifest
	// anvilManifest's own PrivacyMode shadows the embedded identity's
	// privacy_mode field, so decode the identity separately too.
	if json.Unmarshal(raw, &m) != nil || json.Unmarshal(raw, &m.deploymentIdentity) != nil {
		return anvilManifest{}, nil, errors.New("invalid anvil deployment file")
	}
	if m.ChainID != AnvilChainID || m.ID == "" || m.Asset != "native_eth" || m.Unit != "gwei" || m.Proof.Circuit != "zkapi-v2-note-bound-v1" || !isHex(m.Contract, 20) {
		return anvilManifest{}, nil, errors.New("the anvil deployment file must describe a native ETH v2 vault on chain 31337")
	}
	for _, u := range []string{m.RPC, m.ServerURL, m.IndexerURL, m.PrivacyMode.InferenceBase, m.Privacy.IssuerURL} {
		if !LoopbackHTTP(u) {
			return anvilManifest{}, nil, errors.New("every URL in the anvil deployment file must be http on a loopback IP")
		}
	}
	return m, raw, nil
}

func anvilDeployment() (deploymentIdentity, []byte, error) {
	m, raw, err := readAnvilManifest()
	if err != nil {
		return deploymentIdentity{}, nil, err
	}
	return m.deploymentIdentity, raw, nil
}

// AnvilInferenceBase is the local provider's OpenAI-compatible base URL.
func AnvilInferenceBase() (string, error) {
	m, _, err := readAnvilManifest()
	if err != nil {
		return "", err
	}
	return m.PrivacyMode.InferenceBase, nil
}
