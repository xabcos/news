-- Search answers left their source marks in news text, such as `([example.com](https://…))`
-- after a sentence; `fetch::validate` now takes them out, and this takes out those kept.
UPDATE items SET
    title = btrim(regexp_replace(title, '\s*[(（]\[[^]]+\]\(https?://[^)\s]+\)[)）]', '', 'g')),
    title_en = btrim(regexp_replace(title_en, '\s*[(（]\[[^]]+\]\(https?://[^)\s]+\)[)）]', '', 'g')),
    summary = btrim(regexp_replace(summary, '\s*[(（]\[[^]]+\]\(https?://[^)\s]+\)[)）]', '', 'g')),
    summary_en = btrim(regexp_replace(summary_en, '\s*[(（]\[[^]]+\]\(https?://[^)\s]+\)[)）]', '', 'g'))
WHERE concat(title, title_en, summary, summary_en) ~ '\]\(https?://';
