# Jinja: output before `continue` or `break` is lost if it is inside an `if`

**What happens**

In a loop, text that an `{% if %}` block has written before a `{% continue %}` or `{% break %}` in the same block does not
reach the prompt. In a chat template this removes whole messages without an error. With the template of
[EXAONE 4.0](https://huggingface.co/LGAI-EXAONE/EXAONE-4.0-1.2B), which handles the system message this way, the system
prompt disappears, and all tools with it.

**Steps**

Save this as `template.jinja`:

```jinja
{%- for message in messages %}
    {%- if message.role == 'system' %}
        {{- 'SYSTEM ' + message.content + '\n' }}
        {%- continue %}
    {%- endif %}
    {{- message.role + ': ' + message.content + '\n' }}
{%- endfor %}
```

```sh
llama-server -m model.gguf --jinja --chat-template-file template.jinja
curl http://localhost:8080/apply-template -d '{"messages": [
  {"role": "system", "content": "You are careful."}, {"role": "user", "content": "Hi"}]}'
```

The reply is `{"prompt":"user: Hi\n"}`. Python's Jinja, with the `loopcontrols` extension that Transformers uses, gives
`SYSTEM You are careful.\nuser: Hi\n`.

**Cause**

`continue` is an exception that the loop catches, in `common/jinja/runtime.cpp`. The `if` statement collects its output
in a list and returns it at the end, so the list is lost when the exception passes through. `break` works the same way.

**Expected**

The text written before `continue` or `break` stays in the output.

**Version:** b13729 (`a7309679f`).
