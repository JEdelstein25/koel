import type { PluginAPI } from '@ampcode/plugin'

export const description =
	'Runs a large code migration from an Amp Space: skills for the intake, section planner, worker, environment, and verification threads. Threads use the Migration Tracker through its MCP server.'

export default async function (amp: PluginAPI) {
	for (const skill of ['intake', 'planner', 'worker', 'environments', 'verification']) await amp.registerSkill({ path: `skills/${skill}` })
}
