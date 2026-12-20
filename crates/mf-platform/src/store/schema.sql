-- External project IDs are local to a domain. The internal project key never leaves this catalog.
CREATE TABLE domain (
 id INTEGER PRIMARY KEY, scope TEXT NOT NULL CHECK(scope IN ('private','org','public')),
 owner TEXT NOT NULL, quota_bytes INTEGER CHECK(quota_bytes >= 0)
) STRICT;
CREATE TABLE project (
 id INTEGER PRIMARY KEY, domain INTEGER NOT NULL REFERENCES domain,
 external INTEGER NOT NULL, label TEXT NOT NULL, manifest_version INTEGER NOT NULL CHECK(manifest_version > 0),
 UNIQUE(domain,external), UNIQUE(id,domain)
) STRICT;
CREATE TABLE binding (
 project INTEGER PRIMARY KEY REFERENCES project, bookmark_key TEXT UNIQUE NOT NULL
) STRICT;
CREATE TABLE membership (
 project INTEGER REFERENCES project, subject TEXT, role TEXT NOT NULL CHECK(role IN ('reader','editor','owner')),
 PRIMARY KEY(project,subject)
) STRICT;
CREATE TABLE object (
 domain INTEGER REFERENCES domain, digest BLOB CHECK(length(digest)=32),
 kind TEXT NOT NULL CHECK(kind IN ('blob','manifest','air-segment')),
 bytes INTEGER NOT NULL CHECK(bytes>=0), born INTEGER NOT NULL,
 backing INTEGER NOT NULL UNIQUE DEFAULT (random() & 9223372036854775807),
 PRIMARY KEY(domain,digest)
) STRICT;
CREATE TABLE part (
 domain INTEGER, manifest BLOB, ordinal INTEGER CHECK(ordinal>=0),
 chunk BLOB NOT NULL, byte_offset INTEGER NOT NULL CHECK(byte_offset>=0),
 PRIMARY KEY(domain,manifest,ordinal),
 FOREIGN KEY(domain,manifest) REFERENCES object, FOREIGN KEY(domain,chunk) REFERENCES object
) STRICT;
CREATE TABLE artifact (
 project INTEGER, domain INTEGER NOT NULL, id BLOB, digest BLOB,
 locator TEXT, expected_sha256 BLOB CHECK(length(expected_sha256)=32),
 media_type TEXT NOT NULL, license_id TEXT, classification TEXT NOT NULL,
 PRIMARY KEY(project,id), FOREIGN KEY(project,domain) REFERENCES project(id,domain),
 FOREIGN KEY(domain,digest) REFERENCES object,
 CHECK(digest IS NOT NULL OR (locator IS NOT NULL AND expected_sha256 IS NOT NULL))
) STRICT;
CREATE TABLE revision (
 project INTEGER REFERENCES project, id INTEGER, type TEXT NOT NULL,
 body BLOB NOT NULL, author TEXT NOT NULL, created INTEGER NOT NULL,
 PRIMARY KEY(project,id), FOREIGN KEY(project,body) REFERENCES artifact
) STRICT;
CREATE TABLE edge (
 project INTEGER, child INTEGER, parent INTEGER, relation TEXT, CHECK(parent<child),
 PRIMARY KEY(project,child,parent,relation), FOREIGN KEY(project,child) REFERENCES revision,
 FOREIGN KEY(project,parent) REFERENCES revision
) STRICT;
CREATE TABLE head (
 project INTEGER, name TEXT, revision INTEGER NOT NULL, generation INTEGER NOT NULL CHECK(generation>0),
 PRIMARY KEY(project,name), FOREIGN KEY(project,revision) REFERENCES revision
) STRICT;
CREATE TABLE run (
 project INTEGER, id TEXT, arch INTEGER NOT NULL, config INTEGER NOT NULL, environment INTEGER NOT NULL,
 dataset INTEGER, seed INTEGER, status TEXT NOT NULL, PRIMARY KEY(project,id),
 FOREIGN KEY(project,arch) REFERENCES revision, FOREIGN KEY(project,config) REFERENCES revision,
 FOREIGN KEY(project,environment) REFERENCES revision, FOREIGN KEY(project,dataset) REFERENCES revision
) STRICT;
CREATE TABLE tag (
 project INTEGER, run TEXT, name TEXT, PRIMARY KEY(project,run,name), FOREIGN KEY(project,run) REFERENCES run
) STRICT;
CREATE TABLE reservation (
 project INTEGER REFERENCES project, id TEXT, parent TEXT CHECK(parent<>id),
 ceiling_micro INTEGER NOT NULL CHECK(ceiling_micro>=0),
 committed_micro INTEGER NOT NULL DEFAULT 0 CHECK(committed_micro>=0),
 spent_micro INTEGER NOT NULL DEFAULT 0 CHECK(spent_micro>=0 AND spent_micro<=ceiling_micro-committed_micro),
 currency TEXT NOT NULL, PRIMARY KEY(project,id), FOREIGN KEY(project,parent) REFERENCES reservation
) STRICT;
CREATE TABLE attempt (
 project INTEGER, run TEXT, epoch INTEGER CHECK(epoch>0), request TEXT NOT NULL, worker TEXT NOT NULL,
 provider_id TEXT, expires INTEGER NOT NULL, state TEXT NOT NULL
 CHECK(state IN ('reserved','submitted','running','cancel_requested','lost','succeeded','failed','cancelled')),
 budget TEXT NOT NULL, cursor INTEGER NOT NULL DEFAULT 0 CHECK(cursor>=0),
 authority_generation INTEGER NOT NULL CHECK(authority_generation>0),
 PRIMARY KEY(project,run,epoch), UNIQUE(project,request), FOREIGN KEY(project,run) REFERENCES run,
 FOREIGN KEY(project,budget) REFERENCES reservation
) STRICT;
CREATE UNIQUE INDEX active_attempt ON attempt(project,run) WHERE state IN ('reserved','submitted','running','cancel_requested');
CREATE UNIQUE INDEX published_attempt ON attempt(project,run) WHERE state='succeeded';
CREATE TABLE observation_batch (
 project INTEGER, run TEXT, epoch INTEGER, seq INTEGER CHECK(seq>0), envelope_hash BLOB NOT NULL CHECK(length(envelope_hash)=32),
 PRIMARY KEY(project,run,epoch,seq), FOREIGN KEY(project,run,epoch) REFERENCES attempt
) STRICT;
CREATE TABLE scalar (
 project INTEGER, run TEXT, epoch INTEGER, seq INTEGER, name TEXT, step INTEGER, value REAL NOT NULL, unit TEXT,
 PRIMARY KEY(project,run,epoch,seq,name,step,unit), FOREIGN KEY(project,run,epoch,seq) REFERENCES observation_batch
) STRICT;
CREATE TABLE run_output (
 project INTEGER, run TEXT, epoch INTEGER, seq INTEGER, role TEXT, revision INTEGER,
 PRIMARY KEY(project,run,epoch,seq,role,revision), FOREIGN KEY(project,run,epoch,seq) REFERENCES observation_batch,
 FOREIGN KEY(project,revision) REFERENCES revision
) STRICT;
CREATE VIEW final_scalar AS SELECT s.* FROM scalar s JOIN attempt USING(project,run,epoch) WHERE state='succeeded';
CREATE VIEW final_run_output AS SELECT o.* FROM run_output o JOIN attempt USING(project,run,epoch) WHERE state='succeeded';
CREATE TABLE charge (
 project INTEGER, provider TEXT, receipt TEXT, run TEXT NOT NULL, epoch INTEGER NOT NULL,
 amount_micro INTEGER NOT NULL, currency TEXT NOT NULL, observed_at INTEGER NOT NULL,
 PRIMARY KEY(project,provider,receipt), FOREIGN KEY(project,run,epoch) REFERENCES attempt
) STRICT;
CREATE TABLE replica (
 domain INTEGER, digest BLOB, site TEXT, checked_at INTEGER NOT NULL,
 state TEXT NOT NULL CHECK(state IN ('verified','missing','quarantined')),
 PRIMARY KEY(domain,digest,site), FOREIGN KEY(domain,digest) REFERENCES object
) STRICT;
CREATE TABLE proof_record (
 project INTEGER, revision INTEGER, proposition BLOB NOT NULL, assumptions BLOB NOT NULL, executable BLOB NOT NULL,
 checker INTEGER NOT NULL, verdict TEXT NOT NULL, PRIMARY KEY(project,revision),
 FOREIGN KEY(project,revision) REFERENCES revision, FOREIGN KEY(project,checker) REFERENCES revision,
 FOREIGN KEY(project,proposition) REFERENCES artifact, FOREIGN KEY(project,assumptions) REFERENCES artifact,
 FOREIGN KEY(project,executable) REFERENCES artifact
) STRICT;
CREATE TABLE knowledge_record (
 project INTEGER, revision INTEGER, source_uri TEXT NOT NULL, retrieved INTEGER NOT NULL,
 source_digest BLOB NOT NULL CHECK(length(source_digest)=32), selector TEXT NOT NULL, evidence_class TEXT NOT NULL,
 PRIMARY KEY(project,revision), FOREIGN KEY(project,revision) REFERENCES revision
) STRICT;
CREATE TABLE model_state (
 project INTEGER, revision INTEGER, architecture INTEGER NOT NULL, weights BLOB NOT NULL,
 training_state BLOB, step INTEGER NOT NULL CHECK(step>=0), PRIMARY KEY(project,revision),
 FOREIGN KEY(project,revision) REFERENCES revision, FOREIGN KEY(project,architecture) REFERENCES revision,
 FOREIGN KEY(project,weights) REFERENCES artifact, FOREIGN KEY(project,training_state) REFERENCES artifact
) STRICT;
CREATE TABLE pin (
 domain INTEGER, digest BLOB, owner INTEGER DEFAULT (random() & 9223372036854775807), expires INTEGER,
 PRIMARY KEY(domain,digest,owner), UNIQUE(owner), FOREIGN KEY(domain,digest) REFERENCES object
) STRICT;
CREATE TABLE grant_record (
 project INTEGER, id TEXT, artifact BLOB NOT NULL, grantee TEXT NOT NULL, purpose TEXT NOT NULL,
 byte_start INTEGER, byte_count INTEGER, expires INTEGER NOT NULL, revoked INTEGER NOT NULL CHECK(revoked IN (0,1)),
 PRIMARY KEY(project,id), FOREIGN KEY(project,artifact) REFERENCES artifact,
 CHECK((byte_start IS NULL AND byte_count IS NULL) OR (byte_start IS NOT NULL AND byte_start>=0 AND byte_count IS NOT NULL AND byte_count>0))
) STRICT;
CREATE TABLE event (
 project INTEGER REFERENCES project, seq INTEGER CHECK(seq>0), origin TEXT NOT NULL, origin_seq INTEGER NOT NULL CHECK(origin_seq>0),
 request BLOB NOT NULL, actor TEXT NOT NULL, kind TEXT NOT NULL, payload BLOB NOT NULL,
 envelope_hash BLOB NOT NULL CHECK(length(envelope_hash)=32),
 PRIMARY KEY(project,seq), UNIQUE(project,origin,origin_seq), UNIQUE(project,origin,request)
) STRICT;
CREATE TABLE sync_cursor (
 project INTEGER REFERENCES project, origin TEXT, through_seq INTEGER NOT NULL CHECK(through_seq>=0),
 PRIMARY KEY(project,origin)
) STRICT;
CREATE TABLE outbox (
 project INTEGER, seq INTEGER, PRIMARY KEY(project,seq), FOREIGN KEY(project,seq) REFERENCES event
) STRICT;
CREATE TABLE receipt (
 project INTEGER, request BLOB, revision INTEGER NOT NULL, seq INTEGER NOT NULL,
 PRIMARY KEY(project,request), FOREIGN KEY(project,revision) REFERENCES revision, FOREIGN KEY(project,seq) REFERENCES event
) STRICT;
-- A released request keeps its identity without keeping the bytes live.
CREATE TABLE segment_request (
 domain INTEGER REFERENCES domain, request BLOB, digest BLOB NOT NULL CHECK(length(digest)=32),
 owner INTEGER NOT NULL UNIQUE, released INTEGER NOT NULL CHECK(released IN (0,1)),
 PRIMARY KEY(domain,request)
) STRICT;
CREATE TABLE air_identity (
 domain INTEGER, digest BLOB, profile TEXT, schema_version TEXT, semantic_root BLOB NOT NULL CHECK(length(semantic_root)=32),
 PRIMARY KEY(domain,digest,profile,schema_version), FOREIGN KEY(domain,digest) REFERENCES object
) STRICT;
CREATE TABLE revision_object (
 project INTEGER, revision INTEGER, ordinal INTEGER CHECK(ordinal>=0), artifact BLOB NOT NULL,
 PRIMARY KEY(project,revision,ordinal), FOREIGN KEY(project,revision) REFERENCES revision,
 FOREIGN KEY(project,artifact) REFERENCES artifact
) STRICT;
