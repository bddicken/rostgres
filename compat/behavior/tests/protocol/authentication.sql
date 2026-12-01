-- Logging in with passwords.  The first pg_hba.conf line a connection
-- matches decides how it authenticates; the password the role has stored
-- decides what it can answer; only after that are the role's own
-- attributes (LOGIN, VALID UNTIL, CONNECTION LIMIT) and the database
-- looked at.  A refused connection is recorded with everything the server
-- said, and the statement that wanted it is not run.
--
-- A password given in plain text is stored with a random salt, which the
-- state probe at the end of the test would see.  So the roles get SCRAM
-- verifiers made beforehand (password 'NAME-pw', salt 'salt-of-NAME'
-- padded with dots to 16 bytes, 4096 iterations) or MD5 hashes, which
-- have no salt; and a password the test sets in plain text is taken away
-- again before the end.
--
-- The runner adds 'local all postgres trust' above these lines, for its
-- own connections and for the session main.

--@ hba local all carl reject
--@ hba local all carl trust
--@ hba local all dora trust
--@ hba local all dora reject
--@ hba local all shut reject
--@ hba local all +staff password
--@ hba local db_md5 all md5
--@ hba local db_plain all password
--@ hba local all all scram-sha-256

SELECT rule_number, line_number, type, database, user_name, auth_method, options, error
FROM pg_hba_file_rules ORDER BY rule_number;
SELECT DISTINCT file_name FROM pg_hba_file_rules;
SHOW password_encryption;
SHOW scram_iterations;

CREATE DATABASE db_md5;
CREATE DATABASE db_plain;
CREATE ROLE ann LOGIN PASSWORD 'SCRAM-SHA-256$4096:c2FsdC1vZi1hbm4uLi4uLg==$Ua6OSJhhD9fWlvUckyYyGHgM5VH3vV/1N3hNB8O7FIs=:KBCFGn4ciwcHRuNUji3QrsAxTgLN6XStcaPaB2K7omA=';
-- md5 of 'ben-pw' || 'ben'
CREATE ROLE ben LOGIN PASSWORD 'md5e7845a4a151aeda807c3c0110ab2bfcb';
CREATE ROLE carl LOGIN PASSWORD 'SCRAM-SHA-256$4096:c2FsdC1vZi1jYXJsLi4uLg==$Tgiq80B+rR6GZWYzPt3HriixQ15W4wmq9xalekqVb30=:n8/8H88C9Zyq/WoOt2sTERDVL/YbZ48KfmzhCaOXUJ0=';
CREATE ROLE dora LOGIN;
CREATE ROLE shut LOGIN;
CREATE ROLE nopw LOGIN;
CREATE ROLE ghost NOLOGIN PASSWORD 'SCRAM-SHA-256$4096:c2FsdC1vZi1naG9zdC4uLg==$6snQVHW4cRxPLK+K2Xt/LvjPjJ6A/cNYbb9f/OY/tCA=:ShMQCt9rPw1PO+V621heYgrtkNDXX7vsys+KjR6Qpf4=';
CREATE ROLE old LOGIN VALID UNTIL '2000-01-01 00:00:00+00' PASSWORD 'SCRAM-SHA-256$4096:c2FsdC1vZi1vbGQuLi4uLg==$q4O8+7Q9Ww2zpAGyjJnRSOJj9yWOSJvXHc9jWhzFOdQ=:jWvWrIz+PtNS3lqtA2tCnYfgCA1FVCDINs/81x6QyA4=';
CREATE ROLE solo LOGIN CONNECTION LIMIT 1 PASSWORD 'SCRAM-SHA-256$4096:c2FsdC1vZi1zb2xvLi4uLg==$LW1nNjF/1+iIdrW6hL45rI7Ak5R+mBNRi3evczhQIQs=:1ld9R66vgFUqrn0DPcHO43m/Lf+TlM6KWMu57vFAths=';
CREATE ROLE staff NOLOGIN;
CREATE ROLE fred LOGIN IN ROLE staff PASSWORD 'SCRAM-SHA-256$4096:c2FsdC1vZi1mcmVkLi4uLg==$S3Wt1UGrW9BNmglsb0NysOxN6TZr20A5wd5BGGMbRrI=:ujaOPwI51vC10idE5vbpIxqSAsDh1+t+/tTa4C+d3vM=';
CREATE ROLE eve LOGIN;
SELECT rolname, rolcanlogin, rolconnlimit, rolvaliduntil, rolpassword
FROM pg_authid WHERE rolname IN ('ann', 'ben', 'carl', 'dora', 'ghost', 'old', 'solo', 'fred', 'eve')
ORDER BY rolname;

-- SCRAM, the default: the right password, a wrong one, none at all.
--@ session ann user=ann password=ann-pw
SELECT current_user, session_user, system_user, current_database();
--@ session ann_wrong user=ann password=wrong
SELECT 'not run';
--@ session ann_none user=ann
SELECT 'not run';
-- The md5 method, for a role whose password is stored as SCRAM, uses
-- SCRAM; the password method takes it in clear text.
--@ session ann_md5 user=ann dbname=db_md5 password=ann-pw
SELECT system_user, current_database();
--@ disconnect ann_md5
--@ session ann_plain user=ann dbname=db_plain password=ann-pw
SELECT system_user, current_database();
--@ disconnect ann_plain
--@ session ann_plain_wrong user=ann dbname=db_plain password=nope
SELECT 'not run';
--@ session ann_plain_none user=ann dbname=db_plain
SELECT 'not run';

-- A password stored as MD5: SCRAM cannot use it, the md5 method asks for
-- an MD5 answer (which the runner does not give), and the password method
-- checks the clear text against the hash.
--@ session ben user=ben password=ben-pw
SELECT 'not run';
--@ session ben_md5 user=ben dbname=db_md5 password=ben-pw
SELECT 'not run';
--@ session ben_plain user=ben dbname=db_plain password=ben-pw
SELECT current_user, system_user, current_database();
--@ disconnect ben_plain

-- The first line that matches wins: carl is rejected whatever his
-- password and wherever he goes, dora is let in on trust.
--@ session carl user=carl password=carl-pw
SELECT 'not run';
--@ session carl_plain user=carl dbname=db_plain password=carl-pw
SELECT 'not run';
--@ session dora user=dora
SELECT current_user, system_user IS NULL AS no_authenticated_identity;
--@ disconnect dora
--@ session shut user=shut password=whatever
SELECT 'not run';

-- No password stored, and no such role: the same answer either way, so
-- that a client cannot tell which.
--@ session nopw user=nopw password=anything
SELECT 'not run';
--@ session nopw_plain user=nopw dbname=db_plain password=anything
SELECT 'not run';
--@ session nobody user=nobody password=anything
SELECT 'not run';
--@ session nobody_plain user=nobody dbname=db_plain password=anything
SELECT 'not run';
-- On trust the role is looked up at once.
--@ session nobody_trusted user=dora dbname=nowhere
SELECT 'not run';

-- The database, LOGIN, VALID UNTIL and CONNECTION LIMIT are checked after
-- the password: a wrong one is reported first.
--@ session ann_nodb user=ann dbname=nowhere password=ann-pw
SELECT 'not run';
--@ session ann_nodb_wrong user=ann dbname=nowhere password=wrong
SELECT 'not run';
--@ session ghost user=ghost password=ghost-pw
SELECT 'not run';
--@ session ghost_wrong user=ghost password=wrong
SELECT 'not run';
--@ session old user=old password=old-pw
SELECT 'not run';
--@ session main
ALTER ROLE old VALID UNTIL 'infinity';
--@ session old
SELECT current_user;
--@ disconnect old
--@ session main
ALTER ROLE ghost LOGIN;
--@ session ghost
SELECT current_user;
--@ disconnect ghost

--@ session solo1 user=solo password=solo-pw
SELECT current_user;
--@ session solo2 user=solo password=solo-pw
SELECT 'not run';
--@ session solo2_wrong user=solo password=wrong
SELECT 'not run';
--@ session main
SELECT rolname, count(*) FROM pg_stat_activity JOIN pg_roles ON oid = usesysid
WHERE application_name LIKE 'solo%' GROUP BY rolname;
--@ disconnect solo1
--@ session solo2
SELECT current_user;
--@ disconnect solo2
--@ session main
ALTER ROLE solo CONNECTION LIMIT 0;
--@ session solo1
SELECT 'not run';
--@ session main
ALTER ROLE solo CONNECTION LIMIT -1;

-- Group membership in pg_hba.conf: fred is staff, and staff log in by
-- password.  Out of the group, he meets the last line instead.
--@ session fred user=fred password=fred-pw
SELECT current_user, system_user;
--@ disconnect fred
--@ session main
REVOKE staff FROM fred;
--@ session fred
SELECT current_user, system_user;
--@ disconnect fred
--@ session main

-- Changing a password does not touch a session that is already in.
ALTER ROLE ann PASSWORD NULL;
SELECT rolpassword IS NULL AS no_password FROM pg_authid WHERE rolname = 'ann';
--@ session ann
SELECT 'still connected', current_user;
--@ session ann_again user=ann password=ann-pw
SELECT 'not run';
--@ session main
ALTER ROLE ann PASSWORD 'SCRAM-SHA-256$4096:c2FsdC1vZi1hbm4uLi4uLg==$Ua6OSJhhD9fWlvUckyYyGHgM5VH3vV/1N3hNB8O7FIs=:KBCFGn4ciwcHRuNUji3QrsAxTgLN6XStcaPaB2K7omA=';
--@ session ann_again
SELECT current_user;
--@ disconnect ann_again
--@ disconnect ann
--@ session main

-- Passwords set in plain text.  What is stored is a verifier with a new
-- random salt each time; only its fixed parts are looked at.
ALTER ROLE eve PASSWORD 'eve-pw';
SELECT split_part(rolpassword, '$', 1) AS mechanism,
       split_part(split_part(rolpassword, '$', 2), ':', 1) AS iterations,
       length(split_part(split_part(rolpassword, '$', 2), ':', 2)) AS salt_length,
       length(split_part(rolpassword, '$', 3)) AS keys_length,
       rolpassword ~ '^SCRAM-SHA-256\$4096:[A-Za-z0-9+/]{22}==\$[A-Za-z0-9+/]{43}=:[A-Za-z0-9+/]{43}=$' AS well_formed
FROM pg_authid WHERE rolname = 'eve';
--@ session eve user=eve password=eve-pw
SELECT system_user;
--@ disconnect eve
--@ session main
SET scram_iterations = 20000;
ALTER ROLE eve PASSWORD 'eve-pw2';
SELECT split_part(split_part(rolpassword, '$', 2), ':', 1) AS iterations
FROM pg_authid WHERE rolname = 'eve';
--@ session eve password=eve-pw2
SELECT system_user;
--@ disconnect eve
--@ session main
RESET scram_iterations;
--@ error 22023
SET password_encryption = 'plain';
SET password_encryption = 'md5';
ALTER ROLE eve PASSWORD 'eve-pw3';
SELECT rolpassword, rolpassword = 'md5' || md5('eve-pw3' || 'eve') AS as_expected
FROM pg_authid WHERE rolname = 'eve';
--@ session eve password=eve-pw3
SELECT 'not run';
--@ session eve_plain user=eve dbname=db_plain password=eve-pw3
SELECT system_user;
--@ disconnect eve_plain
--@ session main
-- A password given already hashed is stored as it is, whatever
-- password_encryption says.
ALTER ROLE eve PASSWORD 'SCRAM-SHA-256$4096:c2FsdC1vZi1hbm4uLi4uLg==$Ua6OSJhhD9fWlvUckyYyGHgM5VH3vV/1N3hNB8O7FIs=:KBCFGn4ciwcHRuNUji3QrsAxTgLN6XStcaPaB2K7omA=';
SELECT rolpassword LIKE 'SCRAM-SHA-256$%' AS scram FROM pg_authid WHERE rolname = 'eve';
--@ session eve password=ann-pw
SELECT current_user, system_user;
--@ disconnect eve
--@ session main
RESET password_encryption;
-- An empty password is no password.
ALTER ROLE eve PASSWORD '';
SELECT rolname, rolpassword IS NULL AS no_password FROM pg_authid
WHERE rolname IN ('eve', 'nopw', 'ann') ORDER BY rolname;
--@ session eve password=ann-pw
SELECT 'not run';

-- A role can be dropped while it is logged in; the session goes on, and
-- finds itself nameless.  A database cannot be while someone is in it.
--@ session ben_plain
SELECT current_user;
--@ session main
DROP ROLE ben;
--@ session ben_plain
--@ error 42704
SELECT current_user;
--@ session main
DROP DATABASE db_md5;
--@ error 55006
DROP DATABASE db_plain;
--@ disconnect ben_plain
--@ session main
DROP DATABASE db_plain;
SELECT rolname FROM pg_roles WHERE rolname !~ '^pg_' ORDER BY rolname;
