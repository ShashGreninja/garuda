// tier: unit
package main

import "testing"

func TestParseOSRelease(t *testing.T) {
	cases := []struct{ text, pretty, family string }{
		{"ID=fedora\nPRETTY_NAME=\"Fedora Linux 44\"\n", "Fedora Linux 44", "rpm"},
		{"ID=ubuntu\nID_LIKE=debian\nPRETTY_NAME=\"Ubuntu 26.04 LTS\"\n", "Ubuntu 26.04 LTS", "deb"},
		{"ID=linuxmint\nID_LIKE=\"ubuntu debian\"\n", "", "deb"},
		{"ID=\"rocky\"\nID_LIKE=\"rhel centos fedora\"\n", "", "rpm"},
		{"ID=arch\n", "", ""},
	}
	for _, c := range cases {
		pretty, family := parseOSRelease(c.text)
		if pretty != c.pretty || family != c.family {
			t.Errorf("%q: got %q/%q, want %q/%q", c.text, pretty, family, c.pretty, c.family)
		}
	}
}

func TestParseCPUInfo(t *testing.T) {
	model, avx2 := parseCPUInfo("model name\t: AMD Ryzen 7 7840U\nflags\t\t: fpu sse avx avx2 bmi2\n\nmodel name\t: second\n")
	if model != "AMD Ryzen 7 7840U" || !avx2 {
		t.Fatalf("got %q %v", model, avx2)
	}
	if _, avx2 := parseCPUInfo("flags\t: fpu avx avx512f\n"); avx2 {
		t.Fatal("avx alone is not avx2")
	}
}

func TestParseMemTotal(t *testing.T) {
	if got := parseMemTotalMB("MemTotal:       16303120 kB\nMemFree: 1 kB\n"); got != 15921 {
		t.Fatalf("got %d", got)
	}
}

func TestParseNvidiaSMI(t *testing.T) {
	g := parseNvidiaSMI("NVIDIA GeForce RTX 4070, 12282, 575.64.03\nbroken line\n")
	if len(g) != 1 || g[0].VRAMMB != 12282 || g[0].Driver != "575.64.03" || g[0].Name != "NVIDIA GeForce RTX 4070" {
		t.Fatalf("got %+v", g)
	}
}

func TestParseKFDTarget(t *testing.T) {
	for in, want := range map[string]string{
		"cpu_cores_count 8\ngfx_target_version 110000\n": "gfx1100",
		"gfx_target_version 100300":                      "gfx1030",
		"gfx_target_version 90010":                       "gfx90a",
		"gfx_target_version 120001":                      "gfx1201",
		"gfx_target_version 0":                           "",
		"simd_count 0":                                   "",
	} {
		if got := parseKFDTarget(in); got != want {
			t.Errorf("%q: got %q, want %q", in, got, want)
		}
	}
}
