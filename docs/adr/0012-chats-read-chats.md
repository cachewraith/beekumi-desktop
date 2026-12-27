# ADR 0012: a chat can read the other chats of its project

Date: 2026-12-27. Issue #298. Builds on ADR 0008 (agent tools) and 0009 (quoting).

## Decision

A tool set `chats` (`core::agent_tools::chats`): list, read, search. Reading is all it can do. One
switch per project, **Let chats read each other**, off by default, on the project's page under Agent
tools, beside the preview's. It is `chatsRead` in the project's extra keys, which older versions keep.

Which chats a call may see is worked out in `core` from the pane that asks; what they said is read in
`chat::peers`, off the UI thread. The window only says what it knows of a chat now
(`shell/peers.rs`); `beekumi read` takes the messages the same way.

## The boundary

- The project is the one the pane with the key is in. No argument names a project. Another
  project's chat, a shell, the caller itself and an id nobody has get the same answer.
- The switch, the pane and its project are checked at each call, and again before the answer goes
  out: switching off holds at once, also for chats that run.
- Text of other chats leaves only with `> ` before every line, after ADR 0009: with no closing mark
  there is nothing to imitate. Control characters and other line breaks are cleaned first; titles
  are one quoted line.
- A chat in its CLI's own screen is read from claude's and codex's files (`cli_sessions`), and only
  the conversation the app recorded for that pane and opens in it again. Others are listed and say
  they can't be read: a codex chat begun there too, since codex doesn't tell its id. The newest file
  is never taken for it.
- No CLI starts, no view is made, nothing is written or marked read. A working chat is read up to its
  last finished message.
- Left out: shells, side chats, projects on another machine.

## Answers

At most 24 000 bytes (bytes, as a Khmer letter costs a model more than a Latin one). `read` gives the
newest messages in order and names the place to go on from; a message too long for one answer comes
in parts, cut between letters. A place is a hash of the message's id (in a CLI's
file: of the byte its line begins at), so it holds while the chat grows.

## Naming a chat

`@` in the message box lists the project's chats over its files. In the text a chat is
`@Backend#p-1a2b`: the name for people, the id for the agent, so two chats of one name differ. The
message to the CLI gets a note that names the tool and the command `beekumi chats read`, which works
at once also in a chat started before the switch, since every pane has its key from its start.

## Not done

A chat can't ask another one something, nor be told when it changes: that is the team's (ADR 0009).

## Rejected

- An argument for the project, or all projects: one careless call would cross them.
- Sharing the CLI's own transcript files with the agent: they hold tool output and secrets whole, and
  each CLI has its own format.
- An invisible mention with a chip only: a draft, a queued message or a copy would lose the chat.
