# models/templates: the SmolLM3 template has no tool support, but the model's own does

**What happens**

`models/templates/HuggingFaceTB-SmolLM3-3B.jinja` never uses `tools`. With this file, llama-server accepts tools and
leaves them out of the prompt. The template in the model's repository does support them:
<https://huggingface.co/HuggingFaceTB/SmolLM3-3B/blob/main/chat_template.jinja> has
`{%- if xml_tools or python_tools or tools -%}`.

**Steps**

Start llama-server with each file and compare `chat_template_caps` in `/props`:

| Template | `supports_tools` |
| --- | --- |
| `models/templates/HuggingFaceTB-SmolLM3-3B.jinja` | `false` |
| `chat_template.jinja` from the model's repository | `true` |

With the second file, the tools are in the prompt that `/apply-template` returns.

**Expected**

The file in `models/templates` matches the model's current template, or a comment says why it differs.

**Version:** b13729 (`a7309679f`). The template of the model was downloaded on 2026-12-27.
