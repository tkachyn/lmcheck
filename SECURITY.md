# Security

Please report a vulnerability privately, with [a security advisory](https://github.com/tkachyn/lmcheck/security/advisories/new),
and not in a public issue. Say which version you use and how to reproduce it.

What lmcheck promises, so that anything else is a vulnerability:

- It talks only to the server that you name, and never to anyone else. It does not follow redirects to another host.
- The recorder listens on this computer only, and refuses requests that name another computer as their host.
- API keys are never printed, stored or put into a report.
- A recorded session can be read only by your account on Linux and macOS. On Windows it lies in your profile.
- Reports in JSON contain no text of prompts, messages or tool definitions. The text output of `lmcheck why` can quote a
  few words of the part that is the cause.
- Answers of a server, however large or broken, never make the program run something or write outside of its own folder.

Only the latest version gets corrections.
