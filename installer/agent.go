package main

import (
	"bufio"
	"fmt"
	"io"
	"strings"
)

const agentPython = pipelineRoot + "/venv/bin/python"
const agentSetup = pipelineRoot + "/app/installer/connect-agent.py"

func chooseAgent(in *bufio.Reader, out io.Writer) string {
	for {
		fmt.Fprint(out, "\nConnect a coding agent to your wallet?\n"+
			"  1. Claude Code\n  2. Codex\n  3. Antigravity\n  4. Gemini CLI\n"+
			"Choose an agent, or press Enter to skip: ")
		answer, err := in.ReadString('\n')
		switch strings.TrimSpace(answer) {
		case "1":
			return "claude"
		case "2":
			return "codex"
		case "3":
			return "antigravity"
		case "4":
			return "gemini"
		case "":
			return ""
		}
		if err != nil {
			return ""
		}
		fmt.Fprintln(out, "Choose 1, 2, 3 or 4.")
	}
}

func connectAgent(owner, wallet string, in *bufio.Reader, out io.Writer) error {
	home, uid, gid, err := ownerHome(owner)
	if err != nil {
		return err
	}
	if uid == 0 || !exists(agentSetup) {
		return nil
	}
	agent := chooseAgent(in, out)
	if agent == "" {
		return nil
	}
	as := asOwner(home, uid, gid, out)
	if err := as(agentPython, "-I", agentSetup, agent, "--wallet", wallet).Run(); err != nil {
		return fmt.Errorf("fix the agent settings and retry setup as %s: %w", owner, err)
	}
	return nil
}
