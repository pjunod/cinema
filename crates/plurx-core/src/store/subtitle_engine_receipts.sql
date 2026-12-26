-- One row per speech engine that proved a model on a node, with the cold
-- wall time its proof window took. subtitle_model_receipts keeps the portable
-- CPU engine's receipt unchanged; this table is additive, so a daemon that
-- does not know it keeps reading and publishing that one.
CREATE TABLE subtitle_engine_receipts(node_id TEXT NOT NULL,model_id TEXT NOT NULL,engine_sha256 TEXT NOT NULL,receipt_json TEXT NOT NULL CHECK(json_valid(receipt_json)),PRIMARY KEY(node_id,model_id,engine_sha256)) STRICT;
-- next statement
CREATE TABLE subtitle_engine_receipts_schema(singleton INTEGER PRIMARY KEY CHECK(singleton=1),version INTEGER NOT NULL CHECK(version=1)) STRICT;
-- next statement
INSERT INTO subtitle_engine_receipts_schema VALUES(1,1);
