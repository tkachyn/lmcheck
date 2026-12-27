# TUI plugins: `session.idle` is in the types but does not arrive

**What happens**

`context.data.on("session.idle", handler)` is accepted by the types of `@opencode/plugin/tui`, but the handler is never
called. `context.data.listen` does not show the event either.

**Steps**

1. Create a plugin and list its folder in `cli.json`:

   ```js
   import { appendFileSync } from "node:fs"

   export default {
     id: "events",
     setup(context) {
       context.data.listen((event) => appendFileSync("/tmp/events.log", event.details.type + "\n"))
     },
   }
   ```

2. Run `opencode --standalone`, send a message and wait for the end of the reply.

The log ends with `session.execution.failed` and `session.viewed`, or `session.execution.succeeded` after a reply without
an error. There is no `session.idle`.

**Expected**

The event arrives when the session is idle again, or it is removed from the types. The documentation of TUI plugins
uses `session.execution.succeeded`, so the event may be left over from an older version.

**Version:** OpenCode 2.6.7, `@opencode/plugin` 2.6.7, Linux x64.
