-- A boot that resumes an asset already holding a complete content digest
-- binds its node-local attestation at once and re-proves the digest in the
-- background. Until it does, the binding is 'bound'; once it has published a
-- core it is 'published'. Existing bindings, and every binding an earlier
-- binary writes, stay NULL: they were bound after a complete hash.
ALTER TABLE subtitle_translation_source_bindings ADD COLUMN unconfirmed TEXT CHECK(unconfirmed IS NULL OR unconfirmed IN ('bound','published'));
-- next statement
-- Each core accepted under an unconfirmed binding names the node and boot
-- that published it, until that boot's re-proof confirms it. Such a core
-- keeps its asset out of every durable product, and a superseded boot loses
-- exactly these cores. Existing cores, and every core an earlier binary
-- writes, stay NULL: they were published under a complete hash.
ALTER TABLE subtitle_translation_segments ADD COLUMN unproved_node TEXT;
-- next statement
ALTER TABLE subtitle_translation_segments ADD COLUMN unproved_boot TEXT CHECK((unproved_boot IS NULL)=(unproved_node IS NULL));
-- next statement
CREATE INDEX subtitle_translation_segments_unproved ON subtitle_translation_segments(unproved_node,unproved_boot) WHERE unproved_boot IS NOT NULL;
