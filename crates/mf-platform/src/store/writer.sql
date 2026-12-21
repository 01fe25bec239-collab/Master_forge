CREATE TABLE writer_scope (
 id INTEGER PRIMARY KEY CHECK(id=1), domain INTEGER NOT NULL, project INTEGER NOT NULL, incarnation INTEGER NOT NULL,
 policy INTEGER NOT NULL, evidence INTEGER NOT NULL, identity BLOB NOT NULL
) STRICT;
CREATE TABLE permission (
 id BLOB PRIMARY KEY, actor BLOB NOT NULL, rights INTEGER NOT NULL,
 expiry BLOB NOT NULL, parent BLOB REFERENCES permission, quota BLOB NOT NULL, restricted INTEGER NOT NULL, revision INTEGER NOT NULL, revoked INTEGER NOT NULL DEFAULT 0
) STRICT;
CREATE TABLE cell (
 id INTEGER PRIMARY KEY, generation INTEGER NOT NULL, digest BLOB NOT NULL
) STRICT;
CREATE TABLE proposal (
 id INTEGER PRIMARY KEY, binding BLOB NOT NULL, grant_id BLOB NOT NULL, deadline BLOB NOT NULL,
 status TEXT NOT NULL
) STRICT;
CREATE TABLE dependency (
 proposal INTEGER REFERENCES proposal, cell INTEGER, PRIMARY KEY(proposal,cell)
) STRICT;
CREATE TABLE decision (
 seq INTEGER PRIMARY KEY, request BLOB UNIQUE NOT NULL, binding BLOB NOT NULL, action TEXT NOT NULL,
 proposal INTEGER NOT NULL REFERENCES proposal
) STRICT;
CREATE TABLE selection (
 request BLOB REFERENCES decision(request), cell INTEGER, generation INTEGER NOT NULL, digest BLOB NOT NULL,
 PRIMARY KEY(request,cell)
) STRICT;
CREATE TABLE delivery (
 seq INTEGER PRIMARY KEY REFERENCES decision
) STRICT;
CREATE TABLE grant_range (
 grant_id BLOB REFERENCES permission, digest BLOB, start BLOB NOT NULL, end BLOB NOT NULL, PRIMARY KEY(grant_id,digest)
) STRICT;
CREATE TABLE access_log (
 id INTEGER PRIMARY KEY, actor BLOB NOT NULL, grant_id BLOB NOT NULL, at_ms BLOB NOT NULL, operation TEXT NOT NULL, allowed INTEGER NOT NULL
) STRICT;
CREATE TABLE prefix (
 seq INTEGER PRIMARY KEY, request BLOB NOT NULL, body BLOB NOT NULL, outcome TEXT NOT NULL, state BLOB NOT NULL, digest BLOB NOT NULL
) STRICT;
CREATE TABLE campaign (
 id BLOB PRIMARY KEY, content BLOB NOT NULL, generation INTEGER NOT NULL, valid INTEGER NOT NULL
) STRICT;
CREATE TABLE campaign_work (
 work INTEGER PRIMARY KEY, campaign BLOB NOT NULL REFERENCES campaign
) STRICT;
CREATE TABLE ledger_node (
 node INTEGER PRIMARY KEY, ordinal INTEGER UNIQUE NOT NULL, parent INTEGER, phase TEXT NOT NULL, stopped INTEGER NOT NULL, clock INTEGER NOT NULL
) STRICT;
CREATE TABLE ledger_op (
 node INTEGER, lease INTEGER, generation INTEGER, operation INTEGER, attempt INTEGER,
 deadline INTEGER NOT NULL, covered INTEGER, status TEXT NOT NULL, waiting INTEGER, disputed INTEGER NOT NULL, watermark INTEGER,
 cancelled_waiter INTEGER NOT NULL CHECK(cancelled_waiter IN (0,1)),
 PRIMARY KEY(node,lease,generation,operation,attempt)
) STRICT;
CREATE TABLE ledger_post (
 op INTEGER, measurement INTEGER, sequence INTEGER NOT NULL, final INTEGER NOT NULL, reconciled INTEGER NOT NULL,
 conflict INTEGER NOT NULL
) STRICT;
CREATE TABLE ledger_amount (
 kind TEXT, owner INTEGER, meter INTEGER, ticks INTEGER NOT NULL,
 PRIMARY KEY(kind,owner,meter)
) STRICT;
CREATE TABLE assignment (
 attempt INTEGER, epoch INTEGER, node INTEGER NOT NULL, lease INTEGER NOT NULL, operation INTEGER NOT NULL, grant_id BLOB NOT NULL,
 cpu INTEGER NOT NULL, plain INTEGER NOT NULL, shared INTEGER NOT NULL,
 quarantined INTEGER NOT NULL DEFAULT 0, PRIMARY KEY(attempt,epoch), UNIQUE(lease,operation,attempt)
) STRICT;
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
CREATE UNIQUE INDEX sole_winner ON issued(run) WHERE succeeded=1;
CREATE TABLE publication (
 seq INTEGER PRIMARY KEY, request BLOB UNIQUE NOT NULL, run INTEGER UNIQUE NOT NULL, epoch BLOB NOT NULL, digest BLOB NOT NULL,
 FOREIGN KEY(run,epoch) REFERENCES issued
) STRICT;
