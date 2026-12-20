CREATE TABLE domain (
 id INTEGER PRIMARY KEY, scope TEXT NOT NULL CHECK(scope IN ('private','org','public')),
 owner TEXT NOT NULL, quota_bytes INTEGER NOT NULL CHECK(quota_bytes >= 0)
) STRICT;
CREATE TABLE artifact (
 project INTEGER, domain INTEGER NOT NULL, id BLOB, digest BLOB,
 locator TEXT, expected_sha256 BLOB CHECK(length(expected_sha256)=32),
 media_type TEXT NOT NULL, license_id TEXT NOT NULL, classification TEXT NOT NULL,
 PRIMARY KEY(project,id), FOREIGN KEY(project,domain) REFERENCES project(id,domain),
 FOREIGN KEY(domain,digest) REFERENCES object,
 CHECK(digest IS NOT NULL OR (locator IS NOT NULL AND expected_sha256 IS NOT NULL))
) STRICT;
CREATE TABLE revision (
 project INTEGER REFERENCES project, id INTEGER, type TEXT NOT NULL CHECK(type IN ('architecture','mechanism','dataset','config','proof','model','knowledge','finding','evaluation','extension','report','metric_partition','environment')),
 body BLOB NOT NULL, author TEXT NOT NULL, created INTEGER NOT NULL,
 PRIMARY KEY(project,id), FOREIGN KEY(project,body) REFERENCES artifact
) STRICT;
CREATE TABLE grant_record (
 project INTEGER, id TEXT, artifact BLOB NOT NULL, grantee TEXT NOT NULL, purpose TEXT NOT NULL,
 byte_start INTEGER, byte_count INTEGER, expires INTEGER NOT NULL, revoked INTEGER NOT NULL DEFAULT 0 CHECK(revoked IN (0,1)),
 PRIMARY KEY(project,id), FOREIGN KEY(project,artifact) REFERENCES artifact,
 CHECK((byte_start IS NULL AND byte_count IS NULL) OR (byte_start IS NOT NULL AND byte_start>=0 AND byte_count IS NOT NULL AND byte_count>0))
) STRICT;
