-- A catalog written by the first managed version, as SQL text.
PRAGMA foreign_keys=OFF;
BEGIN TRANSACTION;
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
INSERT INTO object VALUES(1,X'8a7db0e239267797dedf4cfe3d25b401925c13d979bb93c2ca4031129accdd82','blob',1,1797897709,637432870294123392);
INSERT INTO object VALUES(1,X'1ab078230491bbf261ecfa6875ea8b2bb25bd0b6d16c08518a77f09ef57695f4','blob',1,1797897709,2283681647388110308);
INSERT INTO object VALUES(1,X'1322d852d6456f653fd4b6bd75c7eee323cffcf8d16e1832e9ff7e3d5c7c1cd8','air-segment',2,1797897709,3078079291677743437);
CREATE TABLE part (
 domain INTEGER, manifest BLOB, ordinal INTEGER CHECK(ordinal>=0),
 chunk BLOB NOT NULL, byte_offset INTEGER NOT NULL CHECK(byte_offset>=0),
 PRIMARY KEY(domain,manifest,ordinal),
 FOREIGN KEY(domain,manifest) REFERENCES object, FOREIGN KEY(domain,chunk) REFERENCES object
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
INSERT INTO pin VALUES(1,X'8a7db0e239267797dedf4cfe3d25b401925c13d979bb93c2ca4031129accdd82',6796268587138552525,NULL);
INSERT INTO pin VALUES(1,X'8a7db0e239267797dedf4cfe3d25b401925c13d979bb93c2ca4031129accdd82',4661167404529941492,NULL);
INSERT INTO pin VALUES(1,X'8a7db0e239267797dedf4cfe3d25b401925c13d979bb93c2ca4031129accdd82',4204668960446904576,NULL);
INSERT INTO pin VALUES(1,X'8a7db0e239267797dedf4cfe3d25b401925c13d979bb93c2ca4031129accdd82',6904612680959132910,NULL);
INSERT INTO pin VALUES(1,X'1ab078230491bbf261ecfa6875ea8b2bb25bd0b6d16c08518a77f09ef57695f4',4952679901225640998,NULL);
INSERT INTO pin VALUES(1,X'1322d852d6456f653fd4b6bd75c7eee323cffcf8d16e1832e9ff7e3d5c7c1cd8',1725301766010804217,NULL);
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
CREATE TABLE segment_request (
 domain INTEGER REFERENCES domain, request BLOB, digest BLOB NOT NULL CHECK(length(digest)=32),
 owner INTEGER NOT NULL UNIQUE, released INTEGER NOT NULL CHECK(released IN (0,1)),
 PRIMARY KEY(domain,request)
) STRICT;
INSERT INTO segment_request VALUES(1,X'30000000000000000000000000000000',X'1322d852d6456f653fd4b6bd75c7eee323cffcf8d16e1832e9ff7e3d5c7c1cd8',1725301766010804217,0);
CREATE TABLE air_identity (
 domain INTEGER, digest BLOB, profile TEXT, schema_version TEXT, semantic_root BLOB NOT NULL CHECK(length(semantic_root)=32),
 PRIMARY KEY(domain,digest,profile,schema_version), FOREIGN KEY(domain,digest) REFERENCES object
) STRICT;
CREATE TABLE revision_object (
 project INTEGER, revision INTEGER, ordinal INTEGER CHECK(ordinal>=0), artifact BLOB NOT NULL,
 PRIMARY KEY(project,revision,ordinal), FOREIGN KEY(project,revision) REFERENCES revision,
 FOREIGN KEY(project,artifact) REFERENCES artifact
) STRICT;
CREATE TABLE execution_index (
 project INTEGER, revision INTEGER,
 execution BLOB NOT NULL CHECK(length(execution)=32),
 subject BLOB NOT NULL CHECK(length(subject)=32),
 workload BLOB NOT NULL CHECK(length(workload)=32),
 PRIMARY KEY(project,revision), FOREIGN KEY(project,revision) REFERENCES revision
) STRICT;
CREATE TABLE domain (
 id INTEGER PRIMARY KEY, scope TEXT NOT NULL CHECK(scope IN ('private','org','public')),
 owner TEXT NOT NULL, quota_bytes INTEGER NOT NULL CHECK(quota_bytes >= 0)
) STRICT;
INSERT INTO domain VALUES(1,'private','local',65536);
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
CREATE TABLE identity_decision (
       domain INTEGER REFERENCES domain, digest BLOB CHECK(length(digest)=32),
       semantic_root BLOB CHECK(length(semantic_root)=32), PRIMARY KEY(domain,digest)
     ) STRICT;
INSERT INTO identity_decision VALUES(1,X'8a7db0e239267797dedf4cfe3d25b401925c13d979bb93c2ca4031129accdd82',NULL);
INSERT INTO identity_decision VALUES(1,X'1ab078230491bbf261ecfa6875ea8b2bb25bd0b6d16c08518a77f09ef57695f4',NULL);
INSERT INTO identity_decision VALUES(1,X'1322d852d6456f653fd4b6bd75c7eee323cffcf8d16e1832e9ff7e3d5c7c1cd8',NULL);
CREATE TABLE writer_scope (
 id INTEGER PRIMARY KEY CHECK(id=1), domain INTEGER NOT NULL, project INTEGER NOT NULL, incarnation INTEGER NOT NULL,
 policy INTEGER NOT NULL, evidence INTEGER NOT NULL, identity BLOB NOT NULL
) STRICT;
INSERT INTO writer_scope VALUES(1,1,2,3,1,1,X'61ce0cf2d2a4e1019cd437ededae9adfef126e4f214c372ce464fd57ddbb2a3b');
CREATE TABLE permission (
 id BLOB PRIMARY KEY, actor BLOB NOT NULL, rights INTEGER NOT NULL,
 expiry BLOB NOT NULL, parent BLOB REFERENCES permission, quota BLOB NOT NULL, restricted INTEGER NOT NULL, revision INTEGER NOT NULL, revoked INTEGER NOT NULL DEFAULT 0
) STRICT;
INSERT INTO permission VALUES(X'07000000000000000000000000000000',X'010000000000000002000000000000000300000000000000040000000000000005000000000000000600000000000000',398,X'0000000000000064',NULL,X'0000000000001000',0,1,0);
CREATE TABLE cell (
 id INTEGER PRIMARY KEY, generation INTEGER NOT NULL, digest BLOB NOT NULL
) STRICT;
INSERT INTO cell VALUES(1,1,X'8a7db0e239267797dedf4cfe3d25b401925c13d979bb93c2ca4031129accdd82');
CREATE TABLE proposal (
 id INTEGER PRIMARY KEY, binding BLOB NOT NULL, grant_id BLOB NOT NULL, deadline BLOB NOT NULL,
 status TEXT NOT NULL
) STRICT;
INSERT INTO proposal VALUES(1,X'86337b26091ced14d56fdd3363575e66bd2db7a8dd149132692a845795d78993',X'07000000000000000000000000000000',X'000000000000005a','Accepted');
INSERT INTO proposal VALUES(2,X'df35aa7fb3db873b2f70322ddd9fef1e64221a09ebe540dbd0885315779a3b6b',X'07000000000000000000000000000000',X'000000000000005a','Pending');
CREATE TABLE dependency (
 proposal INTEGER REFERENCES proposal, cell INTEGER, PRIMARY KEY(proposal,cell)
) STRICT;
INSERT INTO dependency VALUES(1,1);
INSERT INTO dependency VALUES(2,1);
CREATE TABLE decision (
 seq INTEGER PRIMARY KEY, request BLOB UNIQUE NOT NULL, binding BLOB NOT NULL, action TEXT NOT NULL,
 proposal INTEGER NOT NULL REFERENCES proposal
) STRICT;
INSERT INTO decision VALUES(1,X'01000000000000000000000000000000',X'86337b26091ced14d56fdd3363575e66bd2db7a8dd149132692a845795d78993','Accepted',1);
CREATE TABLE selection (
 request BLOB REFERENCES decision(request), cell INTEGER, generation INTEGER NOT NULL, digest BLOB NOT NULL,
 PRIMARY KEY(request,cell)
) STRICT;
INSERT INTO selection VALUES(X'01000000000000000000000000000000',1,1,X'8a7db0e239267797dedf4cfe3d25b401925c13d979bb93c2ca4031129accdd82');
CREATE TABLE delivery (
 seq INTEGER PRIMARY KEY REFERENCES decision
) STRICT;
INSERT INTO delivery VALUES(1);
CREATE TABLE grant_range (
 grant_id BLOB REFERENCES permission, digest BLOB, start BLOB NOT NULL, end BLOB NOT NULL, PRIMARY KEY(grant_id,digest)
) STRICT;
CREATE TABLE access_log (
 id INTEGER PRIMARY KEY, actor BLOB NOT NULL, grant_id BLOB NOT NULL, at_ms BLOB NOT NULL, operation TEXT NOT NULL, allowed INTEGER NOT NULL
) STRICT;
INSERT INTO access_log VALUES(1,X'010000000000000002000000000000000300000000000000040000000000000005000000000000000600000000000000',X'07000000000000000000000000000000',X'000000000000000a','list',1);
INSERT INTO access_log VALUES(2,X'010000000000000002000000000000000300000000000000040000000000000005000000000000000600000000000000',X'07000000000000000000000000000000',X'000000000000000a','seal',1);
CREATE TABLE prefix (
 seq INTEGER PRIMARY KEY, command BLOB NOT NULL, state BLOB NOT NULL, digest BLOB NOT NULL
) STRICT;
INSERT INTO prefix VALUES(0,X'637265617465',X'6f3c23fde67be27d1ac6c6d99e6a733b0a6f0aa1e3381b443b4cb82f6b087ea5',X'e0f4cad10fb7bc100d3c5412c9994fe503a52bab287a39ea883a85495c7650cc');
INSERT INTO prefix VALUES(1,X'07000000000000000000000000000000',X'ecbfcf687f67c1693030bac352e38f41016bc0c903fe3c844806236f97ceba76',X'0e02ea14f093913df6f63d65e71372436eac947570fb9ea5b7e384907205efdb');
INSERT INTO prefix VALUES(2,X'66756e64',X'e23e73b142489160e9713381fee1b6883a2124c88a0600351a28e3f93dad3a58',X'034c03ddc237dc0fc2568d55ebf66ee842a2bd0396860cf08ccb30aabb023a49');
INSERT INTO prefix VALUES(3,X'72657365727665',X'1de4a98019216acfc5d83bf5b43ccf7b301a08ddaff9c9e925762866f7e8d112',X'65abfe1d5dcf8b06febd876a6d07763e858c7436a417b2417990a3eba72e9268');
INSERT INTO prefix VALUES(4,X'72657365727665',X'1de4a98019216acfc5d83bf5b43ccf7b301a08ddaff9c9e925762866f7e8d112',X'fe922fe0c018a7bbbdbea79143edb5a16ca00cc78b40ce97286f807d13273f56');
INSERT INTO prefix VALUES(5,X'86337b26091ced14d56fdd3363575e66bd2db7a8dd149132692a845795d78993',X'055055efbdf0a991f88d621878ce37c88df17777da842dcb4154d308f21ac4cf',X'f85df640036580a7c2bad4d009605e01f5a3f323bed5a4fb853d4657b4d873cd');
INSERT INTO prefix VALUES(6,X'01000000000000000000000000000000',X'28ec5ca21104b4288f330aeca562ab8f46800e7fb7ba3e6be56d0f0b0da384c0',X'a34fd03b6ab47a6f9b52f211c88287a9bbb62d3f1d808779ba4f30f4aa19100a');
INSERT INTO prefix VALUES(7,X'0b000000000000000000000000000000',X'b065f57ca83f9fdd40243759da07970e74c7bb249bd42dce894e5d78c6e8d0da',X'2fce620cf6af9ca6e0c45c5ca148ed7d0da3b76a45822ef1e01cb43e073de775');
INSERT INTO prefix VALUES(8,X'1500000000000000',X'a97622fc8d0f0248495f5861d7a84a72c5f2b47254c675c28605dc6251d4a6aa',X'1dbbe6f7b07b4770dbd7eae30a06cfa407df9ea861666312e6982bfdfd9c1681');
INSERT INTO prefix VALUES(9,X'df35aa7fb3db873b2f70322ddd9fef1e64221a09ebe540dbd0885315779a3b6b',X'8f3fb8e0d7c1793bca9b0f87d864c528ce60ff288b934ab4a2e798aefb5b6454',X'f4410bdf465edb64b20cddf3d3c4427add4925cddfd566b671c89df45074db13');
INSERT INTO prefix VALUES(10,X'6c697374',X'574e3292db0332997ffbc86f5a4cfb2d09db84c7efab5aa1ee5bfb3cbb6e7764',X'c4ade0ce1f06991057cfbd3c6eba62a63770d855fac55368a9ccdf052ba7ae7c');
INSERT INTO prefix VALUES(11,X'30000000000000000000000000000000',X'd0a6e6d00ca56dc38eee1b7f757a4cd37cb20e8f477ed561561006845f9e98cc',X'5f0e790df2efb2918ace475a147f39d770065f6c8feca1aa9f37f87d6fad1491');
INSERT INTO prefix VALUES(12,X'7365616c',X'50dc06a0ddfbd681e5f1de62511176d0b7cea9fdb62e8f6048308f7a8ce02fe0',X'd65a25ba8e934c1eab6aea6ab222b2bed255050281cde23ac2a5fa7cf10101c0');
CREATE TABLE campaign (
 id BLOB PRIMARY KEY, content BLOB NOT NULL, generation INTEGER NOT NULL, valid INTEGER NOT NULL
) STRICT;
INSERT INTO campaign VALUES(X'0b000000000000000000000000000000',X'8a7db0e239267797dedf4cfe3d25b401925c13d979bb93c2ca4031129accdd82',1,1);
CREATE TABLE campaign_work (
 work INTEGER PRIMARY KEY, campaign BLOB NOT NULL REFERENCES campaign
) STRICT;
INSERT INTO campaign_work VALUES(21,X'0b000000000000000000000000000000');
CREATE TABLE ledger_node (
 node INTEGER PRIMARY KEY, ordinal INTEGER UNIQUE NOT NULL, parent INTEGER, phase TEXT NOT NULL, stopped INTEGER NOT NULL, clock INTEGER NOT NULL
) STRICT;
INSERT INTO ledger_node VALUES(0,0,NULL,'Open',0,10);
CREATE TABLE ledger_op (
 node INTEGER, lease INTEGER, generation INTEGER, operation INTEGER, attempt INTEGER,
 deadline INTEGER NOT NULL, covered INTEGER, status TEXT NOT NULL, waiting INTEGER, disputed INTEGER NOT NULL, watermark INTEGER,
 cancelled_waiter INTEGER NOT NULL CHECK(cancelled_waiter IN (0,1)),
 PRIMARY KEY(node,lease,generation,operation,attempt)
) STRICT;
INSERT INTO ledger_op VALUES(0,4,3,7,41,80,NULL,'Admitted',NULL,0,NULL,0);
CREATE TABLE ledger_post (
 op INTEGER, measurement INTEGER, sequence INTEGER NOT NULL, final INTEGER NOT NULL, reconciled INTEGER NOT NULL,
 conflict INTEGER NOT NULL
) STRICT;
CREATE TABLE ledger_amount (
 kind TEXT, owner INTEGER, meter INTEGER, ticks INTEGER NOT NULL,
 PRIMARY KEY(kind,owner,meter)
) STRICT;
INSERT INTO ledger_amount VALUES('limit',0,1,5);
INSERT INTO ledger_amount VALUES('limit',0,3,3000000000);
INSERT INTO ledger_amount VALUES('limit',0,10,10);
INSERT INTO ledger_amount VALUES('upper',1,1,1);
INSERT INTO ledger_amount VALUES('upper',1,3,3000000000);
INSERT INTO ledger_amount VALUES('upper',1,10,8);
CREATE TABLE assignment (
 attempt INTEGER, epoch INTEGER, node INTEGER NOT NULL, lease INTEGER NOT NULL, operation INTEGER NOT NULL, grant_id BLOB NOT NULL,
 cpu INTEGER NOT NULL, plain INTEGER NOT NULL, shared INTEGER NOT NULL,
 quarantined INTEGER NOT NULL DEFAULT 0, PRIMARY KEY(attempt,epoch), UNIQUE(lease,operation,attempt)
) STRICT;
INSERT INTO assignment VALUES(41,3,0,4,7,X'07000000000000000000000000000000',1,200,80,0);
CREATE TABLE stop_delivery (
 node INTEGER PRIMARY KEY,
 outcome TEXT NOT NULL DEFAULT 'Pending' CHECK(outcome IN ('Pending','Confirmed','NoWork'))
) STRICT;
CREATE TABLE supervisor_fact (
 attempt INTEGER, epoch INTEGER, kind INTEGER, seq INTEGER, body BLOB NOT NULL, confirmed INTEGER NOT NULL,
 PRIMARY KEY(attempt,epoch,kind,seq,body)
) STRICT;
CREATE TABLE issued (
 run INTEGER, epoch BLOB, attempt INTEGER NOT NULL, generation INTEGER NOT NULL, succeeded INTEGER NOT NULL DEFAULT 0,
 PRIMARY KEY(run,epoch), UNIQUE(attempt,generation), FOREIGN KEY(attempt,generation) REFERENCES assignment
) STRICT;
CREATE TABLE publication (
 seq INTEGER PRIMARY KEY, request BLOB UNIQUE NOT NULL, run INTEGER UNIQUE NOT NULL, epoch BLOB NOT NULL, digest BLOB NOT NULL,
 FOREIGN KEY(run,epoch) REFERENCES issued
) STRICT;
CREATE UNIQUE INDEX active_attempt ON attempt(project,run) WHERE state IN ('reserved','submitted','running','cancel_requested');
CREATE UNIQUE INDEX published_attempt ON attempt(project,run) WHERE state='succeeded';
CREATE VIEW final_scalar AS SELECT s.* FROM scalar s JOIN attempt USING(project,run,epoch) WHERE state='succeeded';
CREATE VIEW final_run_output AS SELECT o.* FROM run_output o JOIN attempt USING(project,run,epoch) WHERE state='succeeded';
CREATE UNIQUE INDEX receipt_event ON receipt(project,seq);
CREATE INDEX descend ON edge(project,parent,child,relation);
CREATE INDEX runs_by_arch ON run(project,arch);
CREATE INDEX tagged ON tag(project,name,run);
CREATE INDEX ranges ON scalar(project,name,unit,value);
CREATE INDEX by_execution ON execution_index(project,execution,revision);
CREATE INDEX by_subject ON execution_index(project,subject,revision);
CREATE INDEX by_workload ON execution_index(project,workload,revision);
CREATE INDEX by_digest ON artifact(domain,digest);
CREATE UNIQUE INDEX sole_winner ON issued(run) WHERE succeeded=1;
COMMIT;
PRAGMA user_version=6;
