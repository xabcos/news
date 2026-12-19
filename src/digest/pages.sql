SELECT t.id AS topic_id, t.feed_revision, selected.total, selected.updated_at,
       items.id, items.title, items.summary, items.title_en, items.summary_en,
       items.url, items.source, items.published_at, items.first_seen_at, items.tags,
       items.tags_en, items.importance, items.pinned, items.hidden, items.image, items.job,
       {travel} AS travel,
       CASE WHEN t.id = ANY($12) THEN {culture}
            WHEN t.id = ANY($13) THEN {gadgets} END AS catalog
FROM topics t
CROSS JOIN LATERAL (
    -- Use the same descending key as Cursor::of. Arrival-only topics ignore
    -- published_at. Map NULL to -infinity for both ordering and comparison.
    WITH candidates AS (
        SELECT id, pinned, first_seen_at,
               COALESCE(CASE WHEN t.id <> ALL($6) THEN published_at END,
                        '-infinity'::timestamptz) AS posted
        FROM items
        WHERE topic_id = t.id AND day = $2 AND (NOT hidden OR ($4 AND t.id = $5))
    )
    SELECT stats.*, page.id
    FROM (SELECT count(*) AS total, max(first_seen_at) AS updated_at FROM candidates) stats
    LEFT JOIN (
        SELECT id FROM candidates
        WHERE $7::boolean IS NULL OR (pinned, posted, first_seen_at, id)
              < ($7, COALESCE($8, '-infinity'::timestamptz), $9, $10)
        ORDER BY pinned DESC, posted DESC, first_seen_at DESC, id DESC
        LIMIT $11
    ) page ON TRUE
) selected
LEFT JOIN items ON items.id = selected.id
{moment_join}
{item_join}
WHERE t.id = ANY($1) AND t.enabled AND (t.visible OR $4)
  AND (t.owner_user_id IS NULL OR t.owner_user_id = $3)
