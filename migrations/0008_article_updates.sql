-- The latest profiles, events and reviews are ordered by their last edit.
CREATE INDEX articles_kind_updated_idx ON articles (kind, updated_at DESC, id DESC)
    WHERE status = 'published';
