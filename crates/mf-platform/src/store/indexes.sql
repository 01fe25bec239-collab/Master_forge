CREATE INDEX by_digest ON artifact(domain,digest);
CREATE INDEX descend ON edge(project,parent,child,relation);
CREATE INDEX runs_by_arch ON run(project,arch);
CREATE INDEX tagged ON tag(project,name,run);
CREATE INDEX ranges ON scalar(project,name,unit,value);
CREATE TABLE execution_index (
 project INTEGER, revision INTEGER,
 execution BLOB NOT NULL CHECK(length(execution)=32),
 subject BLOB NOT NULL CHECK(length(subject)=32),
 workload BLOB NOT NULL CHECK(length(workload)=32),
 PRIMARY KEY(project,revision), FOREIGN KEY(project,revision) REFERENCES revision
) STRICT;
CREATE INDEX by_execution ON execution_index(project,execution,revision);
CREATE INDEX by_subject ON execution_index(project,subject,revision);
CREATE INDEX by_workload ON execution_index(project,workload,revision);
