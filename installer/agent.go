package main

import (
	"fmt"
	"io"
	"os"
	"slices"
	"strings"

	tea "github.com/charmbracelet/bubbletea"
	"github.com/mattn/go-isatty"
)

const agentPython = pipelineRoot + "/venv/bin/python"
const agentSetup = pipelineRoot + "/app/installer/connect-agent.py"

type harness struct {
	id, name, verify, install string
}

var harnesses = [...]harness{
	{"claude", "Claude Code", "run claude mcp list", "https://code.claude.com/docs/en/quickstart"},
	{"codex", "Codex", "run codex mcp list", "https://developers.openai.com/codex/cli"},
	{"antigravity", "Antigravity", "open MCP Servers in the app or use /mcp in the CLI", "https://antigravity.google/docs/cli/tutorial"},
	{"gemini", "Gemini CLI", "run gemini mcp list or use /mcp in Gemini", "https://geminicli.com/docs/get-started/installation/"},
}

type harnessModel struct {
	selecting bool
	cursor    int
	checked   [len(harnesses)]bool
}

func (m harnessModel) Init() tea.Cmd { return nil }

func (m harnessModel) Update(msg tea.Msg) (tea.Model, tea.Cmd) {
	if k, ok := msg.(tea.KeyMsg); ok {
		return m.key(k.String())
	}
	return m, nil
}

func (m harnessModel) key(k string) (tea.Model, tea.Cmd) {
	switch k {
	case "q", "ctrl+c":
		return harnessModel{}, tea.Quit
	case "esc", "backspace":
		return harnessModel{}, nil
	}
	if !m.selecting {
		m.cursor = moveCursor(m.cursor, k, 2)
		if k == "enter" {
			if m.cursor == 0 {
				return m, tea.Quit
			}
			return harnessModel{selecting: true}, nil
		}
		return m, nil
	}
	m.cursor = moveCursor(m.cursor, k, len(harnesses))
	switch k {
	case " ":
		m.checked[m.cursor] = !m.checked[m.cursor]
	case "enter":
		if slices.Contains(m.checked[:], true) {
			return m, tea.Quit
		}
	}
	return m, nil
}

func (m harnessModel) selected() []harness {
	var result []harness
	for i, agent := range harnesses {
		if m.checked[i] {
			result = append(result, agent)
		}
	}
	return result
}

func (m harnessModel) View() string {
	if !m.selecting {
		body := sTitle.Render("Coding agent setup") + "\n" +
			sText.Render("Do you plan to use a coding agent with Garuda?") + "\n\n" +
			choiceList(m.cursor, "No, finish setup", "Yes, choose coding agents")
		return sPanel.Render(body) + "\n" + keys("↑/↓ choose", "enter next", "q skip")
	}
	var items []string
	for i, agent := range harnesses {
		box := "[ ] "
		if m.checked[i] {
			box = "[x] "
		}
		label := agent.name
		if agent.id == "codex" {
			label += " (installs CLI if missing)"
		}
		items = append(items, box+label)
	}
	body := sTitle.Render("Select coding agents") + "\n" +
		sText.Render("Garuda adds its skill and MCP server to\nthe default settings for each selection.") + "\n\n" +
		choiceList(m.cursor, items...)
	return sPanel.Render(body) + "\n" + keys("↑/↓ move", "space select", "enter connect", "esc back")
}

func runHarnessUI() ([]harness, error) {
	if !isatty.IsTerminal(os.Stdin.Fd()) || !isatty.IsTerminal(os.Stdout.Fd()) {
		return nil, nil
	}
	final, err := tea.NewProgram(harnessModel{}, tea.WithAltScreen(), tea.WithInput(os.Stdin), tea.WithOutput(os.Stdout)).Run()
	if err != nil {
		return nil, err
	}
	return final.(harnessModel).selected(), nil
}

func connectAgents(owner, wallet string, agents []harness, out io.Writer) (bool, error) {
	if len(agents) == 0 {
		return false, nil
	}
	home, uid, gid, err := ownerHome(owner)
	if err != nil {
		return false, err
	}
	if uid == 0 {
		return false, fmt.Errorf("run Garuda from the account that will use the wallet")
	}
	if !exists(agentPython) || !exists(agentSetup) {
		return false, fmt.Errorf("use a Garuda bundle that includes the coding agent setup helper")
	}
	as := asOwner(home, uid, gid, out)
	var connected []harness
	for _, agent := range agents {
		fmt.Fprintf(out, "\nConnecting %s\n", agent.name)
		args := []string{"-I", agentSetup, agent.id, "--wallet=" + wallet, "--no-instructions"}
		retryFlag := ""
		if agent.id == "codex" {
			args = append(args, "--install-codex")
			retryFlag = " --install-codex"
		}
		if err := as(agentPython, args...).Run(); err != nil {
			quotedWallet := "'" + strings.ReplaceAll(wallet, "'", "'\"'\"'") + "'"
			fmt.Fprintf(out, "%s setup failed (%v). To retry after fixing it, run as %s:\n  %s -I %s %s --wallet=%s%s\n",
				agent.name, err, owner, agentPython, agentSetup, agent.id, quotedWallet, retryFlag)
			continue
		}
		connected = append(connected, agent)
	}
	if len(connected) > 0 {
		printAgentInstructions(out, connected)
	}
	return len(connected) > 0, nil
}

func printAgentInstructions(out io.Writer, agents []harness) {
	fmt.Fprintln(out, "\nUse Garuda in your coding agent")
	fmt.Fprintln(out, "1. In a new terminal, run wallet --agent. Complete wallet onboarding if prompted.")
	fmt.Fprintln(out, "   Keep that terminal open for agent requests and approvals.")
	fmt.Fprintln(out, "2. Install your agent if needed, then open or restart it as the wallet owner.")
	fmt.Fprintln(out, "   On WSL, use a client running inside the same WSL distro. Sign in if prompted.")
	fmt.Fprintln(out, "3. Check that ef-wallet is listed and connected.")
	for _, agent := range agents {
		fmt.Fprintf(out, "   %s: %s. Install if needed: %s\n", agent.name, agent.verify, agent.install)
		if agent.id == "codex" {
			fmt.Fprintln(out, "   Codex: type $ and select garuda, then enter check my wallet balance.")
			if kernel, _ := os.ReadFile("/proc/sys/kernel/osrelease"); strings.Contains(strings.ToLower(string(kernel)), "microsoft") {
				fmt.Fprintln(out, "   Windows Codex Desktop: run Connect-CodexDesktop.ps1 from Windows PowerShell.")
			}
		}
	}
	fmt.Fprintln(out, "4. You can also ask: Use Garuda to check my wallet balance.")
	fmt.Fprintln(out, "   Allow the agent in the wallet when asked. The balance appears there.")
}
