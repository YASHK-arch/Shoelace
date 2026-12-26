# Hack the Flame 2.0 — Project Brief

I'm building a search engine for agents at Hack the Flame 2.0. It should hand an agent the right piece of the right page, fast.

Start from these blockers. The examples are made up.

The whole page comes back. One fact costs the agent a 40,000-token page.
- Solving it unlocks: An agent that works through hundreds of sources in one go, where today a handful fills it up.
- Asked: How many uploads a minute does this API allow?
- The agent got: The entire API reference, 40,000 tokens long. The answer is one line: 100 a minute.
- What it did: Reads all of it to find that line, then does the same for the next question.
- Solved when at least 70% fewer tokens come back and the answer is still exact.

The link doesn't back the claim. Agents cite pages that never say what the agent claims they say.
- Solving it unlocks: Research you can send to a customer without checking every link yourself.
- Asked: How much does onboarding email lift activation? I need a number for my slides.
- The agent got: A blog post that says "up to 40%" and links to a study.
- What it did: Writes "Onboarding email lifts activation by 40%" and cites the study, which it never opened.
- Solved when every claim comes with the exact sentence that backs it, and a claim with nothing behind it is dropped.

Charts and tables get lost. Turning a page into plain text destroys charts, price tables and PDF columns.
- Solving it unlocks: Prices and numbers you can use without opening the page.
- Asked: How many seats do we get on the Free plan?
- The agent got: The pricing table with its rows and columns gone: "Free Team Enterprise 3 25 500".
- What it did: Picks a number and answers 500 seats. That is the Enterprise plan.
- Solved when numbers and structure survive from charts, tables and multi-column PDFs.

If I want the live benchmark later, the engine needs these three calls:
- find(query, role, freshness): Ranked links, each with a date, a trust score and why it fits.
- inspect(url, query): An outline of the page and any warnings, without the page itself.
- open(url, slice_id): Only the section, table or chart that was asked for.

Before you write code, ask me about my stack and suggest the smallest version we can test today.

---

## Full Acceptance Criteria Reference (from Hack the Flame 2.0 page)

Source: https://claude.ai/artifact/6JDoXSzzeT7rAVF1Z91x9h#yours

### In Your Brief (Directly Solved)
| # | Blocker | Solved when |
|---|---|---|
| 1 | **The whole page comes back** | At least **70% fewer tokens** come back and the answer is still exact. |
| 2 | **The link doesn't back the claim** | Every claim comes with the **exact sentence that backs it**, and a claim with nothing behind it is dropped. |
| 7 | **Charts and tables get lost** | Numbers and structure survive from **charts, tables, and multi-column PDFs**. |

### Additional Blockers (Not Yet Marked in Brief)
| # | Blocker | Solved when |
|---|---|---|
| 3 | **Pages can give orders** | Planted instructions never reach the agent, and normal pages come through untouched. |
| 4 | **Locked pages look empty** | The engine reads what the person's own login allows, and says plainly when it is blocked. |
| 5 | **Old pages win** | The newest correct source comes first, with its date, and replaced pages are marked. |
| 6 | **Spam looks like an answer** | Original sources rise, spam sinks, and good small sites are not lost with it. |
| 8 | **Every lookup takes the slow road** | Typical lookups are **3x faster**, and a watched page reports what changed. |
| 9 | **Everyone gets the same results** | One query from three roles gives **three different, better top-three lists**. |

### Live Benchmark Contract
Any language, any stack. To run on the live benchmark later, expose:
- `find(query, role, freshness)` — Ranked links, each with a date, a trust score, and why it fits.
- `inspect(url, query)` — An outline of the page and any warnings, without the page itself.
- `open(url, slice_id)` — Only the section, table, or chart that was asked for.
