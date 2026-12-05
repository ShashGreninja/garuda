package main

import (
	"fmt"
	"os"
	"slices"
	"strings"
	"time"

	"github.com/charmbracelet/bubbles/progress"
	"github.com/charmbracelet/bubbles/spinner"
	tea "github.com/charmbracelet/bubbletea"
	"github.com/charmbracelet/lipgloss"
	"github.com/charmbracelet/x/ansi"
)

// ownrail's palette (frontend/ownrail/src/styles/site.css): lime, ink, green, paper, sky.
const (
	lime  = "#bafa15"
	ink   = "#083d26"
	green = "#0d452b"
	paper = "#fff4d9"
	sky   = "#83cfea"
)

var (
	cAccent = lipgloss.AdaptiveColor{Light: green, Dark: lime}
	cText   = lipgloss.AdaptiveColor{Light: ink, Dark: paper}
	cInfo   = lipgloss.AdaptiveColor{Light: "#1d6a86", Dark: sky}
	cMuted  = lipgloss.AdaptiveColor{Light: "#5b6b60", Dark: "#9aa89c"}
	cWarn   = lipgloss.AdaptiveColor{Light: "#9a4a00", Dark: "#ffb35c"}

	sText   = lipgloss.NewStyle().Foreground(cText)
	sAccent = lipgloss.NewStyle().Foreground(cAccent).Bold(true)
	sInfo   = lipgloss.NewStyle().Foreground(cInfo)
	sMuted  = lipgloss.NewStyle().Foreground(cMuted)
	sWarn   = lipgloss.NewStyle().Foreground(cWarn)
	sTitle  = lipgloss.NewStyle().Foreground(cAccent).Bold(true).MarginBottom(1)
	sPicked = lipgloss.NewStyle().Background(lipgloss.Color(lime)).Foreground(lipgloss.Color(ink)).Bold(true).Padding(0, 1)
	sChip   = lipgloss.NewStyle().Background(lipgloss.Color(sky)).Foreground(lipgloss.Color(ink)).Bold(true).Padding(0, 1)
	sPanel  = lipgloss.NewStyle().Border(lipgloss.RoundedBorder()).BorderForeground(cAccent).Padding(1, 2)
	sCard   = lipgloss.NewStyle().Border(lipgloss.RoundedBorder()).BorderForeground(cMuted).Padding(1, 2).Width(30)
	sCardOn = sCard.BorderForeground(cAccent).Border(lipgloss.ThickBorder())
)

// The wordmark, drawn in the spirit of ownrail's block display face.
var glyphs = map[rune][5]string{
	'G': {".####", "#....", "#..##", "#...#", ".####"},
	'A': {".###.", "#...#", "#####", "#...#", "#...#"},
	'R': {"####.", "#...#", "####.", "#..#.", "#...#"},
	'U': {"#...#", "#...#", "#...#", "#...#", ".###."},
	'D': {"####.", "#...#", "#...#", "#...#", "####."},
}

func wordmark() string {
	rowColors := []string{lime, lime, "#9fe86a", "#8fdcae", sky}
	var b strings.Builder
	for r := 0; r < 5; r++ {
		var line strings.Builder
		for _, ch := range "GARUDA" {
			for _, px := range glyphs[ch][r] {
				if px == '#' {
					line.WriteString("██")
				} else {
					line.WriteString("  ")
				}
			}
			line.WriteString("  ")
		}
		b.WriteString(lipgloss.NewStyle().Foreground(lipgloss.Color(rowColors[r])).Render(line.String()) + "\n")
	}
	return b.String()
}

type screen int

const (
	scDetect screen = iota
	scLandlock
	scMap
	scModel
	scPrivacy
	scInstall
	scDone
)

type step struct {
	label, detail string
	sizeMB        int
	run           func() error // nil in a demo: the step is simulated
}

type model struct {
	demo     bool
	manifest Manifest
	owner    string
	inst     *Installer // nil in a demo
	err      error      // why a real install stopped

	screen   screen
	sys      System
	plan     Plan
	rec      Plan // the recommendation, to tell the user what they changed
	cursor   int
	width    int
	spin     spinner.Model
	bar      progress.Model
	detected bool
	minShown bool

	steps         []step
	timings       []string
	stepAt        int
	stepDone      float64 // MB of the current step done
	doneMB        float64
	totalMB       float64
	quitting      bool
	continueSetup bool
}

type detectedMsg System
type splashDoneMsg struct{}
type tickMsg struct{}
type stepDoneMsg struct {
	err     error
	elapsed time.Duration
}

func newModel(m Manifest, demo bool, owner string) model {
	sp := spinner.New(spinner.WithSpinner(spinner.MiniDot), spinner.WithStyle(sAccent))
	return model{demo: demo, manifest: m, owner: owner, spin: sp,
		bar: progress.New(progress.WithGradient(lime, sky), progress.WithoutPercentage())}
}

func (m model) Init() tea.Cmd {
	return tea.Batch(m.spin.Tick,
		func() tea.Msg { return detectedMsg(Detect()) },
		tea.Tick(1200*time.Millisecond, func(time.Time) tea.Msg { return splashDoneMsg{} }))
}

func (m model) Update(msg tea.Msg) (tea.Model, tea.Cmd) {
	switch msg := msg.(type) {
	case tea.WindowSizeMsg:
		m.width = msg.Width
		m.bar.Width = min(60, max(20, msg.Width-20))
		return m, nil
	case spinner.TickMsg:
		var cmd tea.Cmd
		m.spin, cmd = m.spin.Update(msg)
		return m, cmd
	case detectedMsg:
		m.sys, m.detected = System(msg), true
		if m.inst != nil {
			m.sys.Has["browser"] = hasBundleBrowser(m.manifest, m.owner)
		}
		m.plan = Recommend(m.sys)
		if m.inst != nil {
			// Model downloads are opt-in. Keep the hardware-specific suggestion on the map.
			m.plan.QLLM = "remote"
		}
		m.rec = m.plan
		return m.afterSplash(), nil
	case splashDoneMsg:
		m.minShown = true
		return m.afterSplash(), nil
	case tickMsg:
		return m.advance()
	case stepDoneMsg:
		m.timings = append(m.timings, fmt.Sprintf("%s: %s", m.steps[m.stepAt].label, msg.elapsed.Round(time.Millisecond)))
		return m.finishStep(msg.err)
	case tea.KeyMsg:
		return m.key(msg.String())
	}
	return m, nil
}

func (m model) afterSplash() model {
	if m.screen != scDetect || !m.detected || !m.minShown {
		return m
	}
	m.cursor = 0
	switch {
	case m.sys.Landlock == 0:
		m.screen = scLandlock
	default:
		m.screen = scMap
	}
	return m
}

func (m model) key(k string) (tea.Model, tea.Cmd) {
	if k == "ctrl+c" || (k == "q" && m.screen != scInstall) {
		m.quitting = true
		return m, tea.Quit
	}
	switch m.screen {
	case scLandlock:
		// Quit is first: going on without the sandbox has to be a deliberate choice.
		m.cursor = moveCursor(m.cursor, k, 2)
		if k == "enter" {
			if m.cursor == 0 {
				m.quitting = true
				return m, tea.Quit
			}
			m.screen, m.cursor = scMap, 0
		}
	case scMap:
		rows := m.rows()
		m.cursor = moveCursor(m.cursor, k, len(rows))
		switch k {
		case "left", "h", "right", "l", " ":
			r := rows[m.cursor]
			if len(r.opts) > 1 {
				d := 1
				if k == "left" || k == "h" {
					d = len(r.opts) - 1
				}
				i := (indexOf(r.opts, r.get(m.plan)) + d) % len(r.opts)
				r.set(&m.plan, r.opts[i])
			}
		case "m":
			m.screen = scModel
		case "r":
			m.plan = m.rec
		case "enter":
			m.screen, m.cursor = scPrivacy, slices.Index(levels, m.plan.Privacy)
		}
	case scModel:
		m.screen = scMap
	case scPrivacy:
		switch k {
		case "left", "h", "up", "k":
			m.cursor = max(m.cursor-1, 0)
		case "right", "l", "down", "j":
			if m.cursor < 1 || m.plan.ZKAPI { // maximum needs zkAPI
				m.cursor = min(m.cursor+1, len(levels)-1)
			}
		case "esc", "backspace":
			m.screen, m.cursor = scMap, 0
		case "enter":
			m.plan.Privacy = levels[m.cursor]
			m.screen = scInstall
			m.steps = m.installSteps()
			for _, s := range m.steps {
				m.totalMB += float64(s.sizeMB)
			}
			if m.inst != nil {
				m.inst.Plan, m.inst.Family = m.plan, m.sys.Family
				return m, tea.Batch(tick(), m.runStep())
			}
			return m, tick()
		}
	case scDone:
		if k == "enter" {
			m.continueSetup = true
			m.quitting = true
			return m, tea.Quit
		}
	}
	return m, nil
}

func moveCursor(c int, k string, n int) int {
	switch k {
	case "up", "k":
		return (c + n - 1) % n
	case "down", "j", "tab":
		return (c + 1) % n
	}
	return c
}

func indexOf(xs []string, x string) int {
	for i, v := range xs {
		if v == x {
			return i
		}
	}
	return 0
}

// mapRow is one line of the installation map. A row with one option is shown but can't change.
type mapRow struct {
	label string
	opts  []string
	get   func(Plan) string
	set   func(*Plan, string)
}

func (m model) rows() []mapRow {
	p := m.plan
	rows := []mapRow{{
		label: "Extractor", opts: []string{"local", "remote"},
		get: func(p Plan) string { return p.QLLM }, set: func(p *Plan, v string) { p.QLLM = v },
	}}
	planner := []string{"remote"}
	if p.PLocal {
		planner = []string{"remote", "local"}
	}
	rows = append(rows,
		mapRow{label: "Planner", opts: planner,
			get: func(p Plan) string { return p.PLLM }, set: func(p *Plan, v string) { p.PLLM = v }})
	rows = append(rows,
		mapRow{label: "Install profile", opts: []string{"Full", "Quick"},
			get: func(p Plan) string {
				if p.Office == "skip" && p.Browser == "skip" {
					return "Quick"
				}
				return "Full"
			}, set: func(p *Plan, v string) {
				p.Office, p.Browser = m.rec.Office, m.rec.Browser
				if v == "Quick" {
					p.Office, p.Browser = "skip", "skip"
				}
			}},
		mapRow{label: "LibreOffice (Word, Excel)", opts: []string{p.Office}, get: func(p Plan) string { return p.Office }},
		mapRow{label: "Headless Chromium (web)", opts: []string{p.Browser}, get: func(p Plan) string { return p.Browser }})
	return rows
}

var valueWords = map[string]string{
	"local": "on this machine", "remote": "remote", "install": "install", "skip": "skip",
	"present": "already installed", "cpu": "CPU", "cuda": "NVIDIA CUDA", "rocm": "AMD ROCm",
}

func (m model) selected() []Component {
	return m.manifest.Select(m.plan.Facts(m.sys.Family))
}

func (m model) View() string {
	if m.quitting {
		return ""
	}
	var body string
	switch m.screen {
	case scDetect:
		body = m.viewDetect()
	case scLandlock:
		body = m.viewLandlock()
	case scMap:
		body = m.viewMap()
	case scModel:
		body = m.viewModel()
	case scPrivacy:
		body = m.viewPrivacy()
	case scInstall:
		body = m.viewInstall()
	case scDone:
		body = m.viewDone()
	}
	head := wordmark()
	if m.demo {
		head += sChip.Render("DEMO") + sMuted.Render("  nothing on this machine is changed") + "\n"
	}
	out := head + "\n" + body
	if m.width > 0 {
		out = lipgloss.PlaceHorizontal(m.width, lipgloss.Center, out)
	}
	return "\n" + out
}

func (m model) viewDetect() string {
	return m.spin.View() + sText.Render(" Reading this machine: processor, memory, graphics, disk, kernel…")
}

func choiceList(cursor int, items ...string) string {
	var b strings.Builder
	for i, it := range items {
		if i == cursor {
			b.WriteString(sPicked.Render("› "+it) + "\n")
		} else {
			b.WriteString(sText.Render("  "+it+" ") + "\n")
		}
	}
	return b.String()
}

func (m model) viewLandlock() string {
	msg := sWarn.Bold(true).Render("This kernel has no Landlock.") + "\n\n" +
		sText.Render("The extractor reads untrusted files and web pages inside a Landlock sandbox.\n"+
			"Without Landlock it runs with your user's full file access. A newer kernel\n"+
			"(5.13 or later, with Landlock enabled) fixes this.") + "\n\n"
	return sPanel.BorderForeground(cWarn).Render(msg+choiceList(m.cursor,
		"Quit, I'll update the kernel first",
		"Continue without the sandbox: I understand the risk")) + "\n" + keys("↑/↓ choose", "enter confirm")
}

func (m model) viewMap() string {
	s, p := m.sys, m.plan
	var b strings.Builder
	b.WriteString(sTitle.Render("Installation map") + "\n")

	gpu := "none usable"
	if p.GPU != nil {
		gpu = fmt.Sprintf("%s, %.0f GB", p.GPU.Name, float64(p.GPU.VRAMMB)/1024)
	}
	ll := "yes"
	if s.Landlock == 0 {
		ll = sWarn.Render("missing")
	}
	facts := [][2]string{
		{"System", fmt.Sprintf("%s · kernel %s", or(s.Distro, "unknown Linux"), s.Kernel)},
		{"Processor", fmt.Sprintf("%s · %d threads", or(s.CPU, "unknown"), s.Cores)},
		{"Memory", fmt.Sprintf("%.0f GB", float64(s.RAMMB)/1024)},
		{"Graphics", gpu},
		{"Landlock", ll},
	}
	for _, f := range facts {
		b.WriteString(sMuted.Render(fmt.Sprintf("%-10s", f[0])) + sText.Render(f[1]) + "\n")
	}
	b.WriteString("\n")

	for i, r := range m.rows() {
		v := valueWords[r.get(p)]
		if v == "" {
			v = r.get(p)
		}
		changed := r.get(p) != r.get(m.rec)
		label := fmt.Sprintf("%-26s", r.label)
		switch {
		case i == m.cursor && len(r.opts) > 1:
			b.WriteString(sAccent.Render("› "+label) + sPicked.Render("‹ "+v+" ›"))
		case i == m.cursor:
			b.WriteString(sAccent.Render("› "+label) + sMuted.Render(v))
		case len(r.opts) > 1:
			b.WriteString(sText.Render("  "+label) + sAccent.Render(v))
		default:
			b.WriteString(sText.Render("  "+label) + sMuted.Render(v))
		}
		if changed {
			b.WriteString(sInfo.Render("  changed"))
		}
		b.WriteString("\n")
	}

	notes := append([]string{}, p.Notes...)
	notes = append(notes, "Quick skips installing LibreOffice and Chromium. Existing installations are kept.")
	if p.QLLM == "local" && p.QWhere == "cpu" && (s.RAMMB < ram16GB || !s.AVX2) {
		notes = append(notes, "This machine is below the baseline for local extraction: expect slow or unreliable reads.")
	}
	need, free := TotalMB(m.selected()), s.DiskFreeMB
	if need > free {
		notes = append(notes, fmt.Sprintf("Not enough free disk: about %.1f GB is needed and %.1f GB is free.", gb(need), gb(free)))
	}
	if len(notes) > 0 {
		b.WriteString("\n")
		for _, n := range notes {
			b.WriteString(sWarn.Render("! "+n) + "\n")
		}
	}
	b.WriteString("\n" + sText.Render(fmt.Sprintf("Download about %.1f GB", gb(need))) +
		sMuted.Render(fmt.Sprintf(" · %.0f GB free", gb(free))) + "\n")
	return sPanel.Render(strings.TrimRight(b.String(), "\n")) + "\n" +
		keys("↑/↓ move", "←/→ change", "m suggested model", "r reset", "enter continue", "q quit")
}

func (m model) viewModel() string {
	p := m.plan
	where := "the processor"
	if p.QWhere == "gpu" {
		where = fmt.Sprintf("the graphics card (%s)", valueWords[p.Accel])
		if p.Accel == "vulkan" {
			where = "the graphics card (Vulkan)"
		}
	}
	var b strings.Builder
	b.WriteString(sTitle.Render("Suggested extractor model") + "\n")
	b.WriteString(sAccent.Render(p.QModel) + sMuted.Render(fmt.Sprintf("  %.1f GB · thinking off · runs on %s", modelSizeGB[p.QModel], where)) + "\n")
	b.WriteString(sText.Render("Why: "+p.QReason) + "\n")
	if p.QLLM == "remote" {
		b.WriteString(sMuted.Render("The map has it set to remote, so this model isn't downloaded.") + "\n")
	}
	if p.PLLM == "local" {
		b.WriteString("\n" + sAccent.Render(plannerLocal) + sMuted.Render(fmt.Sprintf("  %.0f GB · planner, on the graphics card", modelSizeGB[plannerLocal])) + "\n")
	}
	return sPanel.Render(strings.TrimRight(b.String(), "\n")) + "\n" + keys("any key back")
}

// levels are the privacy levels, in the order of their cards. Every one installs Tor and zkAPI.
var levels = []string{"regular", "enhanced", "maximum"}

func (m model) viewPrivacy() string {
	texts := []string{
		sAccent.Render("Regular") + "\n\n" +
			sText.Render("Model requests and chain traffic go straight to their servers, which see your IP address."),
		sAccent.Render("Enhanced") + "\n\n" +
			sText.Render("Model requests and chain traffic go through Tor, so the servers don't see your IP address."),
		sAccent.Render("Maximum") + "\n\n" +
			sText.Render("Tor, and model requests go through zkAPI, paid from a prepaid deposit with zero-knowledge proofs, so they aren't tied to an account.") +
			"\n\n" + sMuted.Render("x86_64 only"),
	}
	if !m.plan.ZKAPI {
		texts[2] = sMuted.Render("Maximum\n\nNeeds an x86_64 machine.")
	}
	h := 0
	for _, t := range texts {
		h = max(h, lipgloss.Height(sCard.Render(t))-2)
	}
	// Same height for every card, so they read as one choice.
	var cards []string
	for i, t := range texts {
		st := sCard
		if i == m.cursor {
			st = sCardOn
		}
		cards = append(cards, st.Height(h).Render(t))
	}
	row := lipgloss.JoinHorizontal(lipgloss.Top, cards[0], "  ", cards[1], "  ", cards[2])
	if m.width > 0 && m.width < lipgloss.Width(row)+2 {
		row = lipgloss.JoinVertical(lipgloss.Left, cards...)
	}
	// Maximum highlighted: what its zkAPI setup at the end of the install will involve.
	if levels[m.cursor] == "maximum" {
		w := lipgloss.Width(row)
		lines := []string{sAccent.Render("What zkAPI setup involves, after the install"), ""}
		for i, s := range zkapiPreview { // wrapped lines hang under the text, not the number
			lines = append(lines, lipgloss.JoinHorizontal(lipgloss.Top,
				sAccent.Render(fmt.Sprintf("%d. ", i+1)), sText.Width(w-9).Render(s)))
		}
		row += "\n" + sPanel.Padding(0, 2).Width(w-2).Render( // short: the screen is already tall
			strings.Join(lines, "\n"))
	}
	return sTitle.Render("Choose your privacy level") + "\n" + row + "\n" +
		sMuted.Render("Tor and zkAPI are installed at every level. To change the level later, run garuda again.") + "\n\n" +
		keys("←/→ choose", "enter install", "esc back to the map", "q quit")
}

// The install box keeps one size for the whole install: a fixed window of step rows that slides
// with the current step, and every row cut to the box's width.
const (
	installWidth = 76 // outer width, border and padding included
	installRows  = 9
)

func (m model) viewInstall() string {
	w := installWidth
	if m.width > 0 {
		w = min(w, m.width-2)
	}
	inner := w - 6 // the border and the padding
	row := func(s string) string { return ansi.Truncate(s, inner, "…") }

	var b strings.Builder
	b.WriteString(sTitle.Render(fmt.Sprintf("Installing · step %d of %d", min(m.stepAt+1, len(m.steps)), len(m.steps))) + "\n")
	start := max(0, min(m.stepAt-installRows+3, len(m.steps)-installRows))
	for i := start; i < start+installRows; i++ {
		switch {
		case i >= len(m.steps):
			b.WriteString("\n")
		case i < m.stepAt:
			b.WriteString(row(sAccent.Render("✓ ")+sText.Render(m.steps[i].label)) + "\n")
		case i == m.stepAt:
			s := m.steps[i]
			b.WriteString(row(m.spin.View()+" "+sText.Bold(true).Render(s.label)+sMuted.Render("  "+s.detail)) + "\n")
		default:
			b.WriteString(row(sMuted.Render("· "+m.steps[i].label)) + "\n")
		}
	}
	frac := 0.0
	if m.totalMB > 0 {
		frac = min(1, (m.doneMB+m.stepDone)/m.totalMB)
	}
	bar := m.bar
	bar.Width = inner - 6
	b.WriteString("\n" + bar.ViewAs(frac) + sMuted.Render(fmt.Sprintf("  %3.0f%%", frac*100)))
	return sPanel.Width(w-2).Render(b.String()) + "\n" + keys("ctrl+c abort")
}

func (m model) viewDone() string {
	var b strings.Builder
	if m.err != nil {
		b.WriteString(sTitle.Render("The install stopped") + "\n")
		b.WriteString(sText.Render(ansi.Truncate(m.err.Error(), installWidth-6, "…")) + "\n\n")
		b.WriteString(sMuted.Render("Press enter for the whole error.") + "\n")
		return sPanel.Render(strings.TrimRight(b.String(), "\n")) + "\n" + keys("enter quit")
	}
	b.WriteString(sTitle.Render("Garuda files are installed") + "\n")
	if m.demo {
		b.WriteString(sMuted.Render("Demo run: every step above was simulated.") + "\n\n")
	}
	b.WriteString(sText.Render("Next:") + "\n")
	// One Render per line: a multi-line Render pads its first line to the widest one.
	b.WriteString(sAccent.Render("› ") + sText.Render("Set the policy password and choose a wallet in this terminal.") + "\n")
	b.WriteString(sAccent.Render("› ") + sText.Render("Continue to any zkAPI setup, then choose whether to connect a coding agent.") + "\n")
	b.WriteString(sAccent.Render("› ") + sText.Render("Add the Garuda extension from the Chrome Web Store for the side panel.") + "\n")
	b.WriteString(sAccent.Render("› ") + sText.Render("To remove Garuda: ") + sAccent.Render("garuda uninstall") +
		sText.Render(" (your wallet data is kept).") + "\n")
	return sPanel.Render(strings.TrimRight(b.String(), "\n")) + "\n" + keys("enter next")
}

func keys(ks ...string) string {
	return sMuted.Render(strings.Join(ks, "  ·  "))
}

func or(s, def string) string {
	if s == "" {
		return def
	}
	return s
}

func gb(mb int) float64 { return float64(mb) / 1024 }

// installSteps lists what an install does: the manifest's components, then the system setup that
// setup-engine-user.sh does today.
func (m model) installSteps() []step {
	var out []step
	selected := m.selected()
	if in := m.inst; in != nil {
		var packages []string
		for _, c := range selected {
			if names := c.Packages[m.sys.Family]; names != "" {
				packages = append(packages, names)
			}
		}
		out = append(out, step{label: "Verify and stage the selected release files", run: func() error {
			if err := in.prepare(selected); err != nil {
				return err
			}
			in.swap.start(selected)
			return in.saveRecord(nil)
		}})
		if len(packages) != 0 {
			out = append(out, step{label: "Install selected distribution packages", run: func() error {
				return in.packages(strings.Join(packages, " "))
			}})
		}
	}
	for _, c := range selected {
		if m.inst != nil && len(c.Packages) > 0 {
			continue
		}
		var detail string
		switch {
		case c.Model != "":
			detail = "ollama pull " + c.Model
		case len(c.Packages) > 0:
			tool := map[string]string{"deb": "apt-get install", "rpm": "dnf install"}[m.sys.Family]
			detail = strings.TrimSpace(tool + " " + c.Packages[m.sys.Family])
		default:
			detail = fmt.Sprintf("%.0f MB from %s, then sha256 check", float64(c.SizeMB), c.Source)
		}
		st := step{label: c.Name + " " + c.Version, detail: detail, sizeMB: c.SizeMB}
		if in := m.inst; in != nil {
			st.run = func() error {
				if err := in.Component(c); err != nil {
					return err
				}
				return in.recordStep(c.Name, c)
			}
		}
		out = append(out, st)
	}
	for _, s := range setupSteps {
		st := step{label: s.label}
		if in := m.inst; in != nil {
			st.run = func() error {
				if err := s.run(in); err != nil {
					return err
				}
				return in.recordStep(s.label, Component{})
			}
		}
		out = append(out, st)
	}
	st := step{label: "Write the install record", detail: recordPath}
	if in, sel := m.inst, m.selected(); in != nil {
		st.run = func() error { return in.saveRecord(sel) }
	}
	return append(out, st)
}

// runStep runs the current step of a real install off the UI's loop.
func (m model) runStep() tea.Cmd {
	run := m.steps[m.stepAt].run
	return func() tea.Msg {
		start := time.Now()
		err := run()
		return stepDoneMsg{err: err, elapsed: time.Since(start)}
	}
}

// finishStep moves a real install on, or stops it at the first error.
func (m model) finishStep(err error) (tea.Model, tea.Cmd) {
	if err != nil {
		m.err, m.screen = err, scDone
		return m, nil
	}
	m.doneMB += float64(m.steps[m.stepAt].sizeMB)
	m.stepDone, m.stepAt = 0, m.stepAt+1
	if m.stepAt >= len(m.steps) {
		m.screen = scDone
		return m, nil
	}
	return m, m.runStep()
}

func tick() tea.Cmd {
	return tea.Tick(40*time.Millisecond, func(time.Time) tea.Msg { return tickMsg{} })
}

// advance moves the simulated install on. A step takes about 1 ms per 5 MB, between 0.3 s and 2 s,
// so the whole demo finishes in under a minute whatever the map picked.
func (m model) advance() (tea.Model, tea.Cmd) {
	if m.screen != scInstall {
		return m, nil
	}
	if m.inst != nil { // real: the bar follows the bytes downloaded
		m.stepDone = min(float64(m.inst.Done.Load())/(1<<20), float64(m.steps[m.stepAt].sizeMB))
		return m, tick()
	}
	if m.stepAt >= len(m.steps) {
		m.screen = scDone
		return m, nil
	}
	s := m.steps[m.stepAt]
	dur := min(2.0, max(0.3, float64(s.sizeMB)/5000))
	perTick := float64(max(s.sizeMB, 1)) / (dur / 0.04)
	m.stepDone += perTick
	if m.stepDone >= float64(max(s.sizeMB, 1)) {
		m.doneMB += float64(s.sizeMB)
		m.stepDone = 0
		m.stepAt++
	}
	return m, tick()
}

// runUI returns the chosen privacy level if the user continues to post-install setup.
func runUI(man Manifest, demo bool) (privacy string, err error) {
	owner := or(os.Getenv("SUDO_USER"), os.Getenv("USER"))
	m := newModel(man, demo, owner)
	if !demo {
		m.inst = &Installer{Manifest: man, Owner: owner, installLauncher: releaseManifest != ""}
		defer m.inst.swap.close()
	}
	final, err := tea.NewProgram(m, tea.WithAltScreen()).Run()
	if err != nil {
		return "", err
	}
	fm := final.(model)
	if fm.inst != nil && fm.err == nil && fm.screen == scDone && fm.inst.stageDir != "" {
		defer os.RemoveAll(fm.inst.stageDir)
	}
	for _, timing := range fm.timings {
		fmt.Println(timing)
	}
	if fm.inst != nil && len(fm.timings) != 0 {
		fmt.Printf("Remote archive download and checksum: %s\n", time.Duration(fm.inst.downloadTime.Load()).Round(time.Millisecond))
	}
	if fm.err != nil {
		return "", fmt.Errorf("the install stopped: %w\nNothing was rolled back. Run garuda again, or garuda uninstall", fm.err)
	}
	if !fm.continueSetup || fm.stepAt != len(fm.steps) {
		return "", nil
	}
	return fm.plan.Privacy, nil
}
