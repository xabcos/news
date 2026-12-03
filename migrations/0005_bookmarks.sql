-- 收藏: what a reader keeps. `card` is the story as its card showed it when it was kept, so a
-- bookmark outlives the news item it came from, which is pruned by age; a `path` in it names a
-- page of this site, which it doesn't outlive. `target` is the item's or the article's id and
-- leads the key, so a story taken down takes its bookmarks along.
CREATE TABLE bookmarks (
    target uuid NOT NULL,
    user_id bigint NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    card jsonb NOT NULL,
    saved_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (target, user_id)
);
-- A reader's list, newest first, and the ids on it.
CREATE INDEX bookmarks_reader_idx ON bookmarks (user_id, saved_at DESC, target DESC);
