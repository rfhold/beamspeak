const plugin = require("@opencode/plugin")
const ui = require("@opencode/ui")
const { automation, matches, request } = require("./routes.js")

module.exports = plugin.defineWindow((ctx) => {
  const server = ctx.GetService("Server")
  const layout = ctx.GetService("Layout")
  const states = new Map()
  const changed = ctx.CreateSignal()
  const reload = ctx.CreateSignal()
  const watches = "/api/experimental/automation"
  server.OnEvent("automation.").Connect(() => reload.Fire())
  server.OnEvent("session.idle").Connect(() => reload.Fire())
  ctx.AddCommand({ id: "agents", title: "BeamSpeak: Manage agents", run: () => layout.TogglePanel("agents") })
  ctx.AddPanel({
    id: "agents", title: "BeamSpeak",
    onClose: ({ sessionId }) => {
      const state = states.get(sessionId)
      if (state) state.confirm = false
      if (!state?.pending.length && !state?.busy) states.delete(sessionId)
    },
    render(view, { sessionId, directory }) {
      if (!sessionId || !server.IsLocal()) return ui.text("Open a local session to manage BeamSpeak.")
      if (!states.has(sessionId)) {
        states.set(sessionId, { server: "", agent: "", editor: ctx.CreateEditor(), confirm: false, note: "", busy: false, pending: [] })
      }
      const state = states.get(sessionId)
      const version = reload.Version()
      const catalog = server.Resource(
        "/api/mcp/resource?location[directory]=" + server.EncodeUri(directory), version)
      const saved = server.Resource(watches + "?sessionID=" + server.EncodeUri(sessionId), version)
      const key = [sessionId, version, catalog.generation, saved.generation, state.editor.Version(), changed.Version()].join(":")
      return view.Memo("agents", key, () => {
        const text = s => ui.text(s, { size: 12, color: "text-weak" })
        /** @param {ButtonVariant} [variant] */
        const button = (label, run, variant = "outline", disabled = false) =>
          ui.button({ text: label, variant, size: "small", disabled: state.busy || disabled,
            onPress: view.Handler(() => { run(); changed.Fire() }) })
        const nodes = [
          ui.row({ gap: 8, align: "center" }, [
            ui.text("This session", { weight: "semibold", grow: 1 }),
            button("Refresh", () => { reload.Fire() }, "ghost"),
          ]),
        ]
        const panel = () => ui.col({ w: "full", h: "full", scrollY: true, pad: 14, gap: 9 }, nodes)
        const items = catalog.json?.data?.resources ?? []
        const servers = items.filter(i => i.uri === "beamspeak://agents").map(i => i.server)
        if (!servers.length) {
          nodes.push(text(catalog.error || (catalog.status === "loading" ? "Load agents…" : "Connect a BeamSpeak MCP server with agent support.")))
          return panel()
        }
        const host = state.server || servers[0]
        const roster = items.filter(i => i.server === host)
        const agents = roster.filter(i => i.uri.startsWith("beamspeak://agents/") && i.uri.endsWith("/me"))
          .map(i => i.uri.split("/")[3])
        const agent = state.agent || agents[0]
        function choose(serverName, name) {
          state.server = serverName
          state.agent = name
          state.confirm = false
          state.note = ""
          state.editor.SetText("")
        }
        const all = saved.json?.data ?? []
        function run(method, path, message = "") {
          state.busy = true
          state.note = ""
          task.spawn(async () => {
            try {
              const result = await server.RequestAsync(method, path, message ? { text: message } : undefined, { server: "local" })
              if (!result.ok) throw new Error(result.error || "OpenCode refused the request.")
              state.note = message ? "Request sent. Check the session for approval or errors, then refresh." : "Removal requested."
              state.confirm = false
              state.editor.SetText("")
            } catch (e) {
              state.note = String(e)
            } finally {
              state.busy = false
              reload.Fire()
            }
          })
        }
        const ask = (tool, args) =>
          run("POST", `/api/session/${server.EncodeUri(sessionId)}/prompt`, request(host, tool, args))
        for (const s of servers) nodes.push(button(s, () => choose(s, ""), s === host ? "primary" : "outline"))
        if (!servers.includes(host)) {
          nodes.push(text("The previous server is unavailable. Choose a server."))
          return panel()
        }
        if (state.note) nodes.push(text(state.note))
        if (saved.error) nodes.push(text(saved.error))
        nodes.push(text("Agents · shared across sessions"))
        for (const name of agents) nodes.push(button(name, () => choose(host, name), name === agent ? "primary" : "outline"))
        const name = state.editor.Text().trim().toLowerCase()
        const valid = /^[a-z0-9][a-z0-9_-]{0,30}[a-z0-9]$/.test(name) && !agents.includes(name)
        nodes.push(ui.row({ gap: 6 }, [
          ui.field({ editor: state.editor, grow: 1, placeholder: "New agent name", disabled: state.busy }),
          button("Create", () => ask("create_agent", { name }), "outline", !valid),
        ]))
        const sources = []
        if (agents.includes(agent)) {
          nodes.push(text(`Send to this session as ${agent}`))
          for (const event of ["mention", "direct_message"]) sources.push({ server: host, agent, event })
          for (const item of roster) {
            if (item.uri.includes("/channels/") && item.name.startsWith("channel ")) {
              sources.push({ server: host, agent, event: "channel_message", channel: item.name.slice(8) })
            }
          }
        }
        const remove = watch => button("Unbind", () => {
          state.pending = state.pending.filter(p => !matches(watch, sessionId, p))
          run("DELETE", `${watches}/${server.EncodeUri(watch.id)}`)
        })
        for (const source of sources) {
          const watch = all.find(w => matches(w, sessionId, source))
          const label = source.channel ? "#" + source.channel : source.event === "mention" ? "Mentions" : "Direct messages"
          const pending = state.pending.some(p => automation(p).name === automation(source).name)
          nodes.push(ui.row({ gap: 6, align: "center" }, [
            ui.text(label, { grow: 1 }),
            ...(watch ? [text(watch.lastOutcome === "failed" ? "failed" : watch.status), remove(watch)] : [
              button(pending ? "Pending" : "Bind", () => {
                state.pending.push(source)
                ask("automation.create", automation(source))
              }, "outline", !!pending || saved.status !== "ready"),
            ]),
          ]))
        }
        const outstanding = state.pending.filter(p => !all.some(w => matches(w, sessionId, p)))
        state.pending = outstanding
        if (outstanding.length) {
          nodes.push(button("Clear pending after failure", () => { state.pending = [] }, "ghost"))
        }
        for (const w of all) {
          const t = w.trigger
          if (t.server !== host || !t.args?.agent || (t.args.channel != null && typeof t.args.channel !== "string")) continue
          const source = { server: host, agent: t.args.agent, event: t.event, channel: t.args.channel?.slice(1) }
          if (matches(w, sessionId, source) && (!agents.includes(source.agent) ||
            (source.agent === agent && !sources.some(s => matches(w, sessionId, s))))) {
            nodes.push(text(`Unavailable: ${w.name}`), remove(w))
          }
        }
        if (agents.includes(agent)) {
          const bound = all.some(w => w.trigger.server === host && w.trigger.args?.agent === agent) ||
            outstanding.some(p => p.server === host && p.agent === agent)
          if (bound) nodes.push(text("Unbind this agent here before deletion."))
          if (state.confirm) {
            nodes.push(text(`Delete ${agent} on ${host} for every session? The name stays reserved. Other sessions can retain stale watches.`),
              button("Delete permanently", () => ask("delete_agent", { name: agent }), "danger", bound || saved.status !== "ready"),
              button("Cancel", () => { state.confirm = false }))
          } else nodes.push(button(`Delete ${agent}…`, () => {
            choose(host, agent)
            state.confirm = true
          }, "ghost", bound || saved.status !== "ready"))
        }
        return panel()
      })
    },
  })
})
