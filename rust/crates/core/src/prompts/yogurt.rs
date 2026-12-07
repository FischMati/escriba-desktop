//! Verbatim user prompts from FrigadeHQ/yogurt v0.3.79, enhance.ts (MIT, vendor/yogurt/LICENSE).

pub(super) const RULES: &str = r####"- Markdown only. Start right away with the first "## " topic: no title, no introduction, nothing after the last bullet.
- Notes are about the work: customers, deals and prices, numbers, plans, problems, launches, what each person is working on, what was decided. Leave out what was off topic: small talk, greetings, weekends and trips, hobbies, side projects, jokes, gear, errands and other personal chat, and talk about the call itself. Something personal goes in only if the meeting was about it.
- One "## " section per topic, most important first, each named after what it is about in a few specific words (like "Pricing for Acme renewal" or "Desktop app launch", never "Discussion", "Updates" or "Topic 1"). Bring together what was said about one topic at different times. When people took turns giving their own updates, a section per person, like "## Maya's updates", works well.
- Under each topic, "- " bullets with real substance: what was said, found, proposed or decided, and why. Keep the concrete details: names of customers and companies, numbers, prices, dates, tools, and who said it when that matters. A bullet is one full point of up to about 20 words, starting with the point (never "The team discussed"). More detail goes in "  - " bullets under it.
- A decision or an open question goes in its topic, said plainly ("Decided: no paid placements for now").
- Cover the whole meeting, the end as well. A short meeting gets fewer sections, not thinner ones.
- **Bold** rarely: a deadline, a big number or a key term, a few times in all.
- Use only what was said or typed. Never make anything up.
- Last, "## Next steps" (in Spanish) only if someone said they would do something after the meeting: one bullet each, as "- **Name:** what they will do, by when" (when only if it was said), "**You:**" for the person these notes are for, plain words for someone without a name, like "**The designer:**". Leave out jokes and personal errands. Otherwise leave the section out.

The shape, with made-up placeholders:
## <topic>
- <point>
  - <detail>
## <topic>
- <point>
## Next steps
- **<Name>:** <task>, by <when>"####;

pub const TRANSCRIPT_INTRO: &str = r####"Here is the transcript of a meeting. Each line starts with who said it: "You" is the person who recorded it, a name is someone on the call, and "Them" is the other side of the call when no name is known. "Audio" is an uploaded recording with no identified speakers. What to do with it comes after it."####;

#[derive(Default)]
pub struct MeetingContext<'a> {
    pub title: &'a str,
    pub vocabulary: &'a str,
}

impl MeetingContext<'_> {
    pub fn notes(&self, transcript: &str, from_parts: bool) -> String {
        let intro = if from_parts {
            r####"You will write the notes for a meeting that just ended. It was long, so here are notes on each part of it, in order, written from its transcript ("You" is the person these notes are for):"####
        } else {
            TRANSCRIPT_INTRO
        };
        let title = if self.title.trim().is_empty() {
            "Untitled"
        } else {
            self.title
        };
        let spelling = if self.vocabulary.is_empty() {
            String::new()
        } else {
            format!(
                "- Spelling: the transcript was typed by speech to text, which mishears names. These are spelled right: {}. Wherever the transcript has a word that sounds like one of them, write it as spelled here.\n",
                self.vocabulary
            )
        };
        format!(
            r####"{intro}
<transcript>
{transcript}
</transcript>

Write the notes for this meeting, which just ended, for "You" to read later: the work that was talked about, what was decided, and who will do what.

Meeting: {title}
People invited: not known. "You" is the person these notes are for.

How to write them, so they read at a glance:
- Write in Spanish, headings too.
- People: use their names when known, and "You" for the person these notes are for. "Them" is not a name: write who they are in plain words ("the client", "the other person"), or leave out who said it. "Audio" labels an unidentified recording, not a person. Never make up a name.
{spelling}{rules}"####,
            rules = RULES
        )
    }
}

pub fn part(transcript: &str, part: usize) -> String {
    format!(
        r####"Here is part {part} of a long meeting's transcript. "You" is the person taking notes.
<transcript>
{transcript}
</transcript>

Write compact notes on this part only, in Spanish: every topic discussed with its concrete details (numbers, dates, names, tools, examples), what was decided, open questions, and who agreed to do what (by name, "You" for the person taking notes).
Short "- " bullets grouped under a "### " line naming the topic. Nothing else: no introduction, no closing line."####
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use sha2::{Digest, Sha256};

    #[test]
    fn prompts_match_yogurt_0_3_79() {
        // Hashes of enhancePrompt and summaryPrompt evaluated in the upstream TypeScript.
        let meeting = MeetingContext {
            title: "Sample",
            vocabulary: "",
        };
        let spelling = MeetingContext {
            vocabulary: "Acme",
            ..meeting
        };
        for (prompt, expected) in [
            (
                meeting.notes("sample", false),
                "53100665564f04400d17e2a0242af6b4cb0e31f475092b6ff6597244bdd469b3",
            ),
            (
                meeting.notes("sample", true),
                "e87aa42ee7f74187e56242edf47b3de2d17614c9e08dd4ab119f943ecf7bb859",
            ),
            (
                part("sample", 3),
                "4565475d560b705867d246d0350023158eef727ac34cdc648ee7033726be42b6",
            ),
            (
                spelling.notes("sample", false),
                "cc61d2f4449d6334640c1869a535a53018364f17366b9648019555988f3f87f5",
            ),
        ] {
            assert_eq!(data_encoding::HEXLOWER.encode(&Sha256::digest(prompt.as_bytes())), expected);
        }
    }
}
