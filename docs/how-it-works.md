# How `culp why` finds a cause

A model picks its words partly by chance. One wrong answer proves little, and so does one good answer after a change. So
culp counts: it lets the model answer several times before and after each change.

1. **Repeat.** It sends the request of the wrong answer again, unchanged, usually 5 times. If the mistake does not come
   back often enough to tell a difference, it says so and stops.
2. **Compare.** It finds out what the model received of the request. llama-server and Ollama show the prompt that they
   build. There, culp puts a different word in the place of every text, and sees which texts are missing, cut, doubled,
   moved or written in another way. So it need not know what a template or a gateway does, or why. For any other server,
   it makes parts of the request longer and looks whether the reported length of the prompt grows. This step needs no
   luck: a part is lost if the prompt stays the same whatever that part contains.
3. **Mend.** If something is different, it writes the prompt that the model should have got, or looks for another way to
   deliver what is missing, and counts again. If the mistake goes away, the difference is the reason.
4. **Leave out.** If everything arrived, or the loss was not the reason, it leaves out settings, messages, tools and
   descriptions of tools, first in large groups and then in smaller ones, until a small part is left without which the
   mistake goes away. This is [delta debugging](https://www.debuggingbook.org/html/DeltaDebugger.html), with a test that
   can only be trusted after several answers. If the part is a long text, the search goes on with its lines.
5. **Read the answer.** It compares what the model wrote with what the app got, because a server, or a program in front
   of it, can lose a tool call that was correct, change a value or cut the end.
6. **Read the template.** It finds the lines that the chat template adds to every conversation, and leaves them out one
   after another. If the model calls a tool where none is needed, it looks for the line that demands a call and adds
   that an answer in words is allowed. Then it asks the model to call a tool, because a change after which no tool is
   called any more would be no fix.
7. **Put the right words there.** Without a wrong rule, a model often makes another mistake, because it then has no rule
   at all. So culp looks where the words of the wrong answer stand in the conversation, and writes what you expected in
   their place. If the model then gets it right, and does not write the wrong word any more once that text is left out,
   it took its answer from there.
8. **Ask whether it was there at all.** What you expected can be missing from the request, stand in it in another form,
   or be replaced by a mark such as "[removed]". Then no search by leaving something out can find it. culp says where it
   is missing, but calls that the reason only if there is a sign of a loss.
9. **Confirm.** What the search has found is counted once more, and only that count is shown.
10. **Try to prove itself wrong.** A mistake can go away for other reasons than the change:
    - Every attempt has other harmless words at the end of the question, such as a word of thanks. If these are enough to
      end the mistake, the model is undecided, and any change would look like the cause.
    - Leaving out another part of the same size must not be enough either. If there is no such part, or leaving it out
      helps as well, a text that says nothing takes the place of the part that was found. If the mistake then stays, what
      the part says is not the reason: the conversation is too long for the model. To be sure, all of it is replaced by
      text that says nothing, once as long as before and once a quarter as long.
    - The unchanged request, sent once more at the end, must still go wrong.
    - A row of a table is not wrong because the model took its answer from there. If the right answer is in another row
      of the same table, culp says that the two were mixed up, and goes on searching.

A change counts only if a difference that large would come up by luck in less than 1 of 100 cases (Fisher's exact
test, one-sided). 5 wrong answers of 5 against 0 of 5 is enough. If a change helps, but not every time, it gets
twice as many answers: 5 of 5 against 2 of 10 is enough, against 3 of 10 is not. In between, the count is not looked at,
because every look would be another chance for luck. A change that only replaces one mistake by another does not count.

In a long conversation, the server needs minutes to read a changed prompt again. So culp first looks for the cause in a
short copy that makes the same mistake, and what it finds there has to hold in the whole conversation.

## What to keep in mind

- It finds a change that is enough. There can be others, and the smallest one is not guaranteed.
- The steps of the search use only one to five answers each, so a step can be wrong. That can lead the search to a harmless
  part, but rarely to a false result: the part that is found is counted once more from the start, and only this
  count decides. `--runs 20` makes it more certain and takes longer.
- What comes from the comparison in step 2 is certain in one respect only: that text did not reach the model. Whether that
  is the reason is counted like everything else.
- The request is sent twice exactly as it was, and after that with other harmless words each time. The temperature stays as
  it is, because a model can do well at another one.
- Only a mistake that can be recognised can be counted. A call of a tool that does not exist, an empty answer or a call
  that arrives as text is recognised without help. For everything else, say which word should be in the answer or should
  not. Whether a program that the model wrote is correct cannot be judged.
- Some changes help every model, such as repeating the instructions in the last message, or asking the question alone. If
  only such a change helps, culp shows it without calling it the cause.
- "culp cannot tell" is a possible result. The model is named as the cause only if a larger one on the same server gives a
  good answer to the same request. culp can try that on Ollama.

## How often it names a wrong cause

A wrong cause costs more time than none. [A test](../tests/simulation/main.rs) runs the whole search on 1,000 made-up
sessions with a known fault: a misleading line in a rule, an answer or the result of a tool, a setting, a tool or its
description, a text that got lost, was added or shortened on the way, a server that does not recognise a call, or a
conversation that is too long. The made-up models are as unreliable as real ones: they fail without the fault too, or
not every time with it. Some have no fault that could be found. The test fails if more than 2 of 100 results name a wrong
cause. Real models are less regular than these, so the next section counts more.

[A second test](../tests/simulation/invented.rs) asks whether culp needs to know a fault to find it. It makes 53 changes,
such as cutting a text, renaming a field or dropping a message, in the app, on the way to the server, in the template and
on the way back, which gives 129 kinds of faults. Nobody told culp about them, and for half of the kinds the test shows
only the sums, so that nobody can work towards them. It fails if culp finds fewer than 65 of 100, or names a wrong cause
in more than 5 of 100. In 200 sessions without a fault, it must not blame anything.

[Another test](../tests/reported.rs), also with made-up models, rebuilds 40 faults that people reported for real
servers and apps, such as Ollama, llama.cpp, vLLM, LiteLLM and Cline, with a link to each report. For about a third of
them culp cannot tell the cause. Six of them led it to a wrong one when they were first tried.

## How often it finds the cause

Faults were planted, without knowledge of the code, in recorded sessions of small models: in the template, the model
file, the server, the settings, the tools, the conversation or a gateway in between. They were chosen so that the known
checks do not catch them. These are the results of the first try, before anything was changed because of them:

| Set | Cause found | Wrong cause | Could not tell | False alarms in healthy sessions |
| --- | --- | --- | --- | --- |
| 1 | 2 of 8 | 4 | 2 | 0 of 4 |
| 2 | 1 of 8 | 7 | 0 | 0 of 4 |
| 3 | 4 of 8, one of them only the place | 4 | 0 | 0 of 4 |
| 4 | 3 of 8, and 3 more in part | 2 | 0 | 1 of 4 |
| 5 | 4 of 16, and 4 more in part | 4 | 4 | 0 of 6 |
| 6 | 7 of 16, and 2 more in part | 3 | 4 | 0 of 6 |
| 7 | 7 of 16, and 3 more in part | 1 | 5 | 1 of 6 |
| 8 | 19 of 48, and 10 more in part | 10 | 9 | 3 of 15 |
| 9 | 5 of 32, and 7 more in part | 5 | 15 | 0 of 12 |
| 10 | 8 of 32, and 9 more in part | 3 | 12 | 0 of 12 |

culp was extended after each set, so only a new set can be a test. The faults of sets 6 to 10 are rebuilt from reports
of users. In doubt, the worse result was counted.

In sets 8 to 10, about half of the faults were drawn at random from about 400 reports, without those that need a graphics
card or images. The people who built the sets looked for the others themselves. Faults of server versions that were not
at hand were imitated.

After set 9, the search was built anew, because it depended too much on kinds of faults that it knew. Set 10 is the first
test of that. Seven faults of new kinds were added to its 32, to see more of them. The tables below have all 39, and the
results after 15 minutes on 4 processor cores without a graphics card:

| Faults of set 10 | Cause found | In part | Wrong cause | Could not tell |
| --- | --- | --- | --- | --- |
| Of a kind that an earlier set had | 7 of 19 | 3 | 2 | 7 |
| Of a new kind | 3 of 20 | 7 | 2 | 8 |
| In requests below 3,000 tokens | 7 of 20 | 7 | 4 | 2 |
| In long sessions, about 10,000 tokens | 3 of 19 | 3 | 0 | 13 |

In sets 8 and 9, it was 3 of 34 for the new kinds, with 10 in part and 11 wrong.

2 of the 4 wrong results named no cause, but advised a larger model, which would not have helped. In 4 more sessions the
model was too weak for the task, and culp blamed nothing else in any of them.

The long sessions that ran out of time went on for up to an hour more. That found 2 of the 13 and 2 more in part, and
gave 2 wrong results, so time is not the only reason why they are hard.

How much a result is worth depends on what it says first, or on `cause.level` in the JSON. These are all 55 sessions of
set 10, also those in which nothing was wrong:

| Result | Count | Right | In part | Wrong or missed |
| --- | --- | --- | --- | --- |
| `proven`: seen in what the server got or did | 7 | 5 | 2 | 0 |
| `likely`: it explains the mistake, but there can be other reasons | 12 | 5 | 5 | 2 |
| No cause named, or out of time | 36 | 16 | 3 | 17 |

## Time

The model has to answer many times. The number of answers is between about 10, if something was lost, and 100. With a
model that answers in 2 seconds that is between half a minute and a few minutes. The search stops after 15 minutes, or
after `--minutes`, and shows what it knows by then. `culp why --continue` goes on from there, also after Ctrl-C.

## What is stored

`culp record` keeps the last session in one file on this computer, `~/.local/state/culp/last-session.jsonl` on
Linux, `~/Library/Application Support/culp/` on macOS and `%LOCALAPPDATA%\culp\` on Windows. It contains the whole
conversation, so also the files that your agent has read. On Linux and macOS only your account can read it. Keys and other
headers are not kept. The next recording replaces it; delete it at any time.

In the same folder, `search.jsonl` keeps the answers of the model during a search, so that a search that was stopped can
go on. A search that finishes deletes it, and a new one replaces it. `tries.jsonl` does the same for `culp try`, until
it is used for another session.

The folder also has the last result of `culp why`, for `culp report`, and the last corrected chat template or
Modelfile if there was one.

culp talks only to the server that you name. The recorder listens on this computer only.
