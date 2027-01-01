CREATE TABLE sharing_export_limits (
    grant_id TEXT PRIMARY KEY REFERENCES sharing_exports(id) ON DELETE CASCADE,
    limits_json TEXT NOT NULL CHECK(json_valid(limits_json))
) STRICT;
CREATE TABLE sharing_import_limits (
    import_id TEXT PRIMARY KEY REFERENCES sharing_imports(id) ON DELETE CASCADE,
    claim_id TEXT NOT NULL,
    revision INTEGER NOT NULL CHECK(revision > 0),
    limits_json TEXT CHECK(limits_json IS NULL OR json_valid(limits_json))
) STRICT;
CREATE TABLE sharing_observed_limits (
    import_id TEXT PRIMARY KEY REFERENCES sharing_imports(id) ON DELETE CASCADE,
    claim_id TEXT NOT NULL,
    grant_id TEXT NOT NULL,
    limits_json TEXT NOT NULL CHECK(json_valid(limits_json))
) STRICT;
