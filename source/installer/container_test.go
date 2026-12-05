// tier: integration
package main

import (
	"bytes"
	"crypto/sha256"
	"encoding/hex"
	"encoding/json"
	"fmt"
	"net/http"
	"net/http/httptest"
	"os"
	"os/exec"
	"os/user"
	"path/filepath"
	"strconv"
	"strings"
	"syscall"
	"testing"
)

// TestContainerInstall installs and uninstalls for real, as root, with fake binaries served over
// HTTP, then checks what setup-engine-user.sh would have left. It changes the system, so it runs
// only inside a throwaway container: installer/container-test.sh runs it on Debian and Fedora.
// The distro's package manager installs acl for real (getfacl checks the ACL with it).
// Not covered: systemd (containers have none) and a real Ollama pull.
// regression: policy-engine D238
func TestContainerInstall(t *testing.T) {
	if os.Getenv("GARUDA_CONTAINER") != "1" || os.Geteuid() != 0 {
		t.Skip("changes the system: run installer/container-test.sh")
	}
	must := func(name string, args ...string) string {
		t.Helper()
		out, err := exec.Command(name, args...).CombinedOutput()
		if err != nil {
			t.Fatalf("%s %v: %v\n%s", name, args, err, out)
		}
		return string(out)
	}
	// The owner was in pe-clients (dev mode); setgid mode takes them out. bob is anyone else.
	must("groupadd", "--system", clientsGroup)
	must("useradd", "-m", "-G", clientsGroup, "alice")
	must("useradd", "-m", "bob")
	os.MkdirAll("/home/alice/.config/chromium", 0o700) // alice has used Chromium, not Chrome
	// alice already set the extension's models; Garuda must leave them.
	os.MkdirAll("/home/alice/.config/wallet-extension", 0o700)
	os.WriteFile("/home/alice/.config/wallet-extension/models.json", []byte("mine"), 0o600)

	engineFake := `#!/bin/sh
case "$1" in
  access-mode) echo "$2" > "$HOME/access-mode" ;;
  password) umask 077; read -r pw; printf '{"passwordHash":"%s"}' "$pw" > "$HOME/.config/policy-engine/store.json" ;;
esac
`
	core := tarGz(t,
		entry{name: "policy-engine", body: engineFake, mode: 0o755},
		entry{name: "wallet", body: "#!/bin/sh\n[ \"$1\" = ensure-wallet ] || exit 1\necho \"$(id -u) $*\" >> /tmp/add-wallet.calls\nprintf '%s\\n' \"$2\"\n", mode: 0o755},
		entry{name: "wallet-host", body: "#!/bin/sh\n", mode: 0o755},
		entry{name: "wallet-mcp", body: "#!/bin/sh\n", mode: 0o755},
		entry{name: "policy-engine.service", body: "[Service]\n", mode: 0o644})
	// cast as the wallet step calls it: `wallet new DIR NAME -p`, `wallet import NAME -i -k DIR`.
	castFake := `#!/bin/sh
case "$1 $2" in
  "wallet new") printf '{"crypto":{}}' > "$3/$4" ;;
  "wallet address") if [ -e /tmp/cast-mistyped ]; then rm /tmp/cast-mistyped; exit 1; fi ;;
  "wallet import") printf '{"crypto":{}}' > "$6/$3" ;;
esac
`
	cast := tarGz(t, entry{name: "cast", body: castFake, mode: 0o755})
	// zkapi-clientd makes its profile, unless /tmp/zkapi-broken says setup failed first.
	zkFake := `#!/bin/sh
echo "$(id -u) $*" >> /tmp/zkapi.calls
[ -e /tmp/zkapi-broken ] && exit 1
mkdir -p "$2" && echo '{}' > "$2/config.json"
[ ! -e /tmp/zkapi-unfunded ] || { printf 'Deposit amount in USD (network fees are extra): '; exit 0; }
[ -e /tmp/zkapi-incomplete ] || printf '\nConfiguration ready.\n'
`
	zk := tarGz(t,
		entry{name: "bin/zkapi-clientd", body: zkFake, mode: 0o755},
		entry{name: "bin/zkapi-walletd", body: "#!/bin/sh\n", mode: 0o755},
		entry{name: "share/zkapi-clientd/proof-setup/keys", body: "k", mode: 0o644})
	files := map[string][]byte{"/core.tar.gz": core, "/cast.tar.gz": cast, "/zkapi.tar.gz": zk}
	srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) { w.Write(files[r.URL.Path]) }))
	defer srv.Close()
	sum := func(b []byte) string { s := sha256.Sum256(b); return hex.EncodeToString(s[:]) }
	man := Manifest{Release: "test", ExtensionID: "abcdefghijklmnopabcdefghijklmnop", Components: []Component{
		{ID: "core", URL: srv.URL + "/core.tar.gz", SHA256: sum(core), Dest: coreDir},
		{ID: "cast", URL: srv.URL + "/cast.tar.gz", SHA256: sum(cast), Dest: castDir},
		{ID: "zkapi", URL: srv.URL + "/zkapi.tar.gz", SHA256: sum(zk), Dest: zkapiDir},
		// The real package manager picks the alternative it has (D228).
		{ID: "acl", Packages: map[string]string{"deb": "garuda-no-such-package|acl", "rpm": "garuda-no-such-package|acl"}},
	}}
	in := &Installer{Manifest: man, Plan: Plan{Privacy: "maximum", QLLM: "local", QModel: "qwen3.5:4b", PLLM: "remote"}, Family: Detect().Family, Owner: "alice"}
	for _, c := range man.Components {
		if err := in.Component(c); err != nil {
			t.Fatal(err)
		}
	}
	os.MkdirAll(pipelineRoot+"/app", 0o777) // a group- and other-writable tree, to be fixed
	for _, s := range setupSteps {
		if err := s.run(in); err != nil {
			t.Fatalf("%s: %v", s.label, err)
		}
	}
	if err := in.saveRecord(man.Components); err != nil {
		t.Fatal(err)
	}
	var out bytes.Buffer
	if err := finish(strings.NewReader("hunter22\n"), &out, "maximum"); err != nil {
		t.Fatal(err)
	}
	// The level's Tor setting in the engine's store (D232): absent is on; regular turns it off,
	// keeping the rest of the store and its owner and mode.
	if b, _ := os.ReadFile(storePath); strings.Contains(string(b), "torOff") || !strings.Contains(string(b), "hunter22") {
		t.Errorf("maximum: store %s", b)
	}
	if err := finish(strings.NewReader(""), &out, "regular"); err != nil {
		t.Fatal(err)
	}
	var store map[string]any
	if b, _ := os.ReadFile(storePath); json.Unmarshal(b, &store) != nil || store["torOff"] != true || store["passwordHash"] != "hunter22" {
		t.Errorf("regular: store %v", store)
	}
	euid, _, _ := userIDs(engineUser)
	for _, f := range []string{storePath, strings.TrimSuffix(storePath, ".json") + ".lock"} {
		if st := stat(t, f); int(st.Uid) != euid || st.Mode&0o777 != 0o600 {
			t.Errorf("%s: uid %d mode %o", f, st.Uid, st.Mode&0o777)
		}
	}
	if err := setTor(true); err != nil {
		t.Fatal(err)
	}
	if b, _ := os.ReadFile(storePath); strings.Contains(string(b), "torOff") {
		t.Errorf("enhanced again: store %s", b)
	}

	// The owner's cast wallet (D229): made, then picked again, then another imported; each one
	// registered through `wallet add-wallet` as alice. The engine's socket only has to exist.
	os.MkdirAll("/run/policy-engine", 0o750)
	os.WriteFile(engineSocket, nil, 0o600)
	ks := "/home/alice/.foundry/keystores"
	auid, agid := aliceIDs(t)
	// The first time, the password typed again doesn't match: that keystore goes, and the next
	// try makes savings.
	os.WriteFile("/tmp/cast-mistyped", nil, 0o600)
	os.Chown("/tmp/cast-mistyped", auid, agid) // cast runs as alice, in sticky /tmp
	if _, err := ownerWallet("alice", strings.NewReader("1\nsavings\n1\nsavings\n"), &out); err != nil {
		t.Fatal(err)
	}
	if _, err := os.Stat("/tmp/cast-mistyped"); err == nil || !strings.Contains(out.String(), "didn't match") {
		t.Error("the mistyped password wasn't caught")
	}
	if _, err := ownerWallet("alice", strings.NewReader("SAVINGS\n"), &out); err != nil {
		t.Fatal(err)
	}
	os.WriteFile("/home/alice/bad.json", []byte(`{"not":"a keystore"}`), 0o600)
	os.WriteFile("/home/alice/old.json", []byte(`{"Crypto":{}}`), 0o600)
	os.WriteFile("/root-only.json", []byte(`{"crypto":{}}`), 0o600)
	for _, f := range []string{"/home/alice/bad.json", "/home/alice/old.json"} {
		os.Chown(f, auid, agid)
	}
	answers := "\n3\ntravel\n/home/alice/bad.json\n3\ntravel\n/root-only.json\n3\ntravel\n~/old.json\n"
	if _, err := ownerWallet("alice", strings.NewReader(answers), &out); err != nil {
		t.Fatal(err)
	}
	if _, err := ownerWallet("alice", strings.NewReader(""), &out); err == nil {
		t.Error("an ended input must stop the wallet step, not loop")
	}
	calls, _ := os.ReadFile("/tmp/add-wallet.calls")
	want := fmt.Sprintf("%d ensure-wallet savings %[2]s/savings\n%[1]d ensure-wallet savings %[2]s/savings\n%[1]d ensure-wallet travel %[2]s/travel\n", auid, ks)
	if string(calls) != want {
		t.Errorf("wallet add-wallet calls:\n%s\nwant:\n%s", calls, want)
	}
	// The optional agent step runs the bundled helper as the wallet owner.
	for _, path := range []string{agentPython, agentSetup} {
		if err := os.MkdirAll(filepath.Dir(path), 0o755); err != nil {
			t.Fatal(err)
		}
	}
	if err := os.WriteFile(agentSetup, nil, 0o644); err != nil {
		t.Fatal(err)
	}
	helper := "#!/bin/sh\nprintf '%s %s %s\\n' \"$(id -u)\" \"$HOME\" \"$*\"\n[ \"$3\" != codex ]\n"
	if err := os.WriteFile(agentPython, []byte(helper), 0o755); err != nil {
		t.Fatal(err)
	}
	var agentOutput bytes.Buffer
	if connected, err := connectAgents("alice", "savings", nil, &agentOutput); connected || err != nil {
		t.Fatal(err)
	}
	if strings.Contains(agentOutput.String(), agentSetup) {
		t.Fatal("skipping agent setup ran the helper")
	}
	agentOutput.Reset()
	if connected, err := connectAgents("alice", "savings", harnesses[:], &agentOutput); !connected || err != nil {
		t.Fatalf("connected %t: %v", connected, err)
	}
	for _, agent := range harnesses {
		want := fmt.Sprintf("%d /home/alice -I %s %s --wallet=savings --no-instructions --install-client", auid, agentSetup, agent.id)
		if !strings.Contains(agentOutput.String(), want) {
			t.Errorf("agent setup output:\n%s\nwant %s", agentOutput.String(), want)
		}
	}
	output := agentOutput.String()
	if !strings.Contains(output, "Codex setup failed") || !strings.Contains(output, "Gemini CLI: run gemini mcp list") ||
		strings.Contains(output, "Codex: run codex mcp list") {
		t.Errorf("failed agents should get retry instructions and working agents should get next steps:\n%s", output)
	}
	for _, f := range []string{ks, ks + "/savings", ks + "/travel"} {
		st := stat(t, f)
		if int(st.Uid) != auid || st.Mode&0o077 != 0 {
			t.Errorf("%s: uid %d mode %o", f, st.Uid, st.Mode&0o777)
		}
	}
	if b, _ := os.ReadFile(ks + "/travel"); string(b) != `{"Crypto":{}}` {
		t.Errorf("imported keystore %q: not the owner's file, or not copied whole", b)
	}

	// zkAPI's setup (D230): Garuda's answers become zkapi-clientd's flags, run as alice on the
	// profile the wallet reads; a profile already there is left alone; bad answers are asked
	// again, and ended input or a failed setup never fails the install.
	zdir := "/home/alice/.config/zkapi-clientd"
	zkRun := func(answers string) string {
		t.Helper()
		var o bytes.Buffer
		if err := zkapiSetup("alice", strings.NewReader(answers), &o); err != nil {
			fmt.Fprintln(&o, err)
		}
		return o.String()
	}
	// The test made ~/.config as root; a real one is alice's. Sepolia, fund now: $0 and -5 are
	// refused, then the default $20.
	os.Chown("/home/alice/.config", auid, agid)
	if o := zkRun("1\n0\n-5\n\n"); !strings.Contains(o, "zkAPI access and private balance verified") {
		t.Errorf("Sepolia, fund now:\n%s", o)
	}
	if o := zkRun("3\n"); !strings.Contains(o, "configuration deferred") {
		t.Errorf("a second run could not defer setup:\n%s", o)
	}
	os.RemoveAll(zdir)
	os.WriteFile("/tmp/zkapi-unfunded", nil, 0o644)
	if o := zkRun("2\n"); !strings.Contains(o, "press Ctrl+C") || !strings.Contains(o, "Sepolia access verified. Funding is pending") || strings.Contains(o, "Mainnet") {
		t.Errorf("Sepolia only, fund later:\n%s", o)
	}
	os.Remove("/tmp/zkapi-unfunded")
	os.RemoveAll(zdir)
	if o := zkRun("1\n"); !strings.Contains(o, "input ended") {
		t.Errorf("ended input:\n%s", o)
	}
	os.WriteFile("/tmp/zkapi-incomplete", nil, 0o644)
	if o := zkRun("2\n"); !strings.Contains(o, "readiness was not confirmed") || strings.Contains(o, "private balance verified") {
		t.Errorf("failed setup:\n%s", o)
	}
	os.Remove("/tmp/zkapi-incomplete")
	calls, _ = os.ReadFile("/tmp/zkapi.calls")
	want = fmt.Sprintf("%[1]d --config-dir %[2]s config --network sepolia --relay-url %[3]s --usd 20\n"+
		"%[1]d --config-dir %[2]s config --network sepolia --relay-url %[3]s\n"+
		"%[1]d --config-dir %[2]s config --network sepolia --relay-url %[3]s\n", auid, zdir, torRelay)
	if string(calls) != want {
		t.Errorf("zkapi-clientd calls:\n%s\nwant:\n%s", calls, want)
	}

	// The engine: its user, its private home, its password set as itself, setgid access mode.
	if g := must("id", "-nG", "alice"); strings.Contains(g, clientsGroup) {
		t.Errorf("alice is still in %s: %s", clientsGroup, g)
	}
	uid, _, _ := userIDs(engineUser)
	for _, p := range []string{engineHome, engineHome + "/.foundry/keystores"} {
		if st := stat(t, p); st.Mode&0o777 != 0o700 || int(st.Uid) != uid {
			t.Errorf("%s: mode %o uid %d", p, st.Mode&0o777, st.Uid)
		}
	}
	if b, _ := os.ReadFile(engineHome + "/access-mode"); strings.TrimSpace(string(b)) != "setgid" {
		t.Errorf("access mode %q", b)
	}
	if b, _ := os.ReadFile(engineHome + "/.config/policy-engine/store.json"); !strings.Contains(string(b), "passwordHash") {
		t.Errorf("no policy password: %q", b)
	}
	if st := stat(t, engineHome+"/.config/policy-engine/store.json"); int(st.Uid) != uid {
		t.Error("the password was set by root, not the engine user")
	}
	if st := stat(t, envPath); st.Mode&0o777 != 0o600 {
		t.Errorf("%s: mode %o", envPath, st.Mode&0o777)
	}

	// wallet-mcp: a plain launcher any agent of alice's can start.
	if st := stat(t, binDir+"/wallet-mcp"); st.Mode&0o7777 != 0o755 || st.Uid != 0 {
		t.Errorf("wallet-mcp: mode %o uid %d", st.Mode&0o7777, st.Uid)
	}

	// wallet: setgid pe-clients, and only alice may run it.
	g, _ := user.LookupGroup(clientsGroup)
	for _, b := range []string{"wallet", "wallet-host"} {
		st := stat(t, binDir+"/"+b)
		if st.Mode&0o7777 != 0o2750 || strconv.Itoa(int(st.Gid)) != g.Gid || st.Uid != 0 {
			t.Errorf("%s: mode %o uid %d gid %d", b, st.Mode&0o7777, st.Uid, st.Gid)
		}
	}
	if acl := must("getfacl", "-p", binDir+"/wallet"); !strings.Contains(acl, "user:alice:r-x") || !strings.Contains(acl, "other::---") {
		t.Errorf("wallet ACL:\n%s", acl)
	}
	if err := asUser("alice", binDir+"/wallet"); err != nil {
		t.Errorf("alice can't run wallet: %v", err)
	}
	if err := asUser("bob", binDir+"/wallet"); err == nil {
		t.Error("bob can run wallet")
	}
	if err := asUser("alice", binDir+"/garuda"); err != nil {
		t.Errorf("alice cannot run garuda: %v", err)
	}
	if err := asUser("bob", binDir+"/garuda"); err == nil {
		t.Error("bob can run garuda")
	}

	// zkAPI on PATH, and its proof files where zkapi-clientd looks: beside the resolved binary.
	for _, b := range zkapiLinks {
		real, err := filepath.EvalSymlinks(binDir + "/" + b)
		if err != nil || real != zkapiDir+"/bin/"+b {
			t.Errorf("%s resolves to %q: %v", b, real, err)
		}
	}
	if _, err := os.Stat(filepath.Join(zkapiDir, "bin", "..", "share", "zkapi-clientd", "proof-setup", "keys")); err != nil {
		t.Errorf("proof files: %v", err)
	}

	// The pipeline tree: root-owned, nothing group- or other-writable.
	if st := stat(t, pipelineRoot+"/app"); st.Uid != 0 || st.Mode&0o022 != 0 {
		t.Errorf("%s/app: uid %d mode %o", pipelineRoot, st.Uid, st.Mode&0o777)
	}

	// alice's files: the native host for Chromium (the browser she has) and the privacy level.
	host := "/home/alice/.config/chromium/NativeMessagingHosts/" + hostName + ".json"
	var reg struct {
		Path    string   `json:"path"`
		Origins []string `json:"allowed_origins"`
	}
	b, _ := os.ReadFile(host)
	if json.Unmarshal(b, &reg) != nil || reg.Path != binDir+"/wallet-host" ||
		len(reg.Origins) != 1 || reg.Origins[0] != "chrome-extension://"+man.ExtensionID+"/" {
		t.Errorf("native host %s: %s", host, b)
	}
	if _, err := os.Stat("/home/alice/.config/google-chrome"); err == nil {
		t.Error("registered for Chrome, which alice doesn't have")
	}
	mode := "/home/alice/.config/wallet/zkapi-mode.json"
	if b, _ := os.ReadFile(mode); string(b) != `{"enabled":true}` {
		t.Errorf("zkAPI mode %q", b)
	}
	var models struct {
		Planner   map[string]string  `json:"planner"`
		Extractor *map[string]string `json:"extractor"`
	}
	b, _ = os.ReadFile("/home/alice/.config/wallet/models.json")
	if json.Unmarshal(b, &models) != nil || models.Planner["provider"] != remoteProvider ||
		models.Extractor == nil || (*models.Extractor)["provider"] != "ollama" || (*models.Extractor)["model"] != "qwen3.5:4b" {
		t.Errorf("wallet models.json: %s", b)
	}
	if b, _ := os.ReadFile("/home/alice/.config/wallet-extension/models.json"); string(b) != "mine" {
		t.Errorf("Garuda overwrote the extension's own settings: %q", b)
	}
	alice, _ := user.Lookup("alice")
	for _, p := range []string{host, mode, "/home/alice/.config/wallet", "/home/alice/.config/wallet/models.json"} {
		if st := stat(t, p); strconv.Itoa(int(st.Uid)) != alice.Uid {
			t.Errorf("%s belongs to uid %d, not alice", p, st.Uid)
		}
	}

	// Uninstall: Garuda's files go, the wallet's data and its owner stay.
	if err := Uninstall(); err != nil {
		t.Fatal(err)
	}
	for _, p := range []string{binDir + "/wallet", binDir + "/policy-engine", binDir + "/wallet-mcp", binDir + "/cast", binDir + "/zkapi-clientd", binDir + "/zkapi-walletd", unitPath, host, InstallRoot, pipelineRoot} {
		if _, err := os.Lstat(p); err == nil {
			t.Errorf("%s is still there", p)
		}
	}
	for _, p := range []string{engineHome + "/.config/policy-engine/store.json", mode} {
		if _, err := os.Stat(p); err != nil {
			t.Errorf("uninstall removed %s", p)
		}
	}
	if _, err := user.Lookup(engineUser); err != nil {
		t.Error("uninstall removed the engine user")
	}
}

func stat(t *testing.T, p string) syscall.Stat_t {
	t.Helper()
	var st syscall.Stat_t
	if err := syscall.Stat(p, &st); err != nil {
		t.Fatal(err)
	}
	return st
}

func aliceIDs(t *testing.T) (int, int) {
	u, err := user.Lookup("alice")
	if err != nil {
		t.Fatal(err)
	}
	uid, _ := strconv.Atoi(u.Uid)
	gid, _ := strconv.Atoi(u.Gid)
	return uid, gid
}

func asUser(name, bin string) error {
	u, err := user.Lookup(name)
	if err != nil {
		return err
	}
	uid, _ := strconv.Atoi(u.Uid)
	gid, _ := strconv.Atoi(u.Gid)
	cmd := exec.Command(bin)
	cmd.SysProcAttr = &syscall.SysProcAttr{Credential: &syscall.Credential{Uid: uint32(uid), Gid: uint32(gid), Groups: []uint32{}}}
	return cmd.Run()
}
