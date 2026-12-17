package comart.rudbman.bridge.meta;

import com.google.gson.JsonArray;
import com.google.gson.JsonObject;
import com.google.gson.JsonPrimitive;
import comart.rudbman.bridge.BridgeException;
import comart.rudbman.bridge.Json;

import java.sql.Connection;
import java.sql.DatabaseMetaData;
import java.sql.PreparedStatement;
import java.sql.ResultSet;
import java.sql.ResultSetMetaData;
import java.sql.SQLException;
import java.sql.Types;
import java.util.ArrayList;
import java.util.Comparator;
import java.util.LinkedHashMap;
import java.util.List;
import java.util.Locale;
import java.util.Map;

/**
 * {@code DESCRIBE kind: "users"}, {@code "roles"}, {@code "privileges"} and
 * {@code "role_members"}: who can log in, which roles there are, and what has
 * been granted to whom.
 *
 * <p>JDBC has no accessor for any of it - {@link DatabaseMetaData} stops at
 * {@code getTablePrivileges} and {@code getColumnPrivileges}, which answer per
 * table and not per grantee - so, like sequences and triggers, each product is
 * a set of catalog queries ({@link Queries}), picked by its {@link Vendor}. A
 * product whose vendor answers {@code null} keeps no users or roles of its own
 * (SQLite, and anything the bridge does not recognize), and
 * {@code SESSION_INFO} says so in {@code security}, so that the explorer has no
 * folder to offer.
 *
 * <h2>Every query of a list runs</h2>
 *
 * <p>A catalog that lists every account is rarely readable by every account:
 * Oracle's {@code DBA_} views and MySQL's {@code mysql} schema need a privilege
 * an application user does not have. So a list holds the full query and the
 * ones that work without it - {@code ALL_USERS}, {@code USER_ROLE_PRIVS},
 * {@code CURRENT_USER()} - and <b>all of them run</b>, each fenced by
 * {@link Attempt}: a refused one adds nothing, and what the others found is
 * merged. A principal is kept once, by name, as the first query that found it
 * described it; a privilege once per grant (level, privilege, object and
 * column), likewise. The full query comes first in each list, so a reader who
 * can see everything gets its richer rows.
 *
 * <h2>Rows, by position</h2>
 *
 * <ul>
 *   <li>{@code users} and {@code roles}: name, host, comment, then any number
 *       of properties, each named by its column label in lower case. A
 *       {@code BOOLEAN} or {@code BIT} column is a JSON boolean, anything else
 *       text; a null is left out. The order of the properties is kept.</li>
 *   <li>{@code privileges}: level ({@code role}, {@code system},
 *       {@code database}, {@code schema}, {@code object}, {@code column}),
 *       privilege - a role's name at level {@code role} - catalog, schema,
 *       object type, object, column, grantor, and whether it is grantable:
 *       {@code Y}, {@code YES}, {@code G}, {@code 1} or {@code TRUE} for
 *       yes, {@code D} or {@code DENY} for SQL Server's {@code DENY}.</li>
 *   <li>{@code role_members}: name, host, whether the member may pass the role
 *       on (same spellings), and {@code USER} or {@code ROLE} where the
 *       product says.</li>
 * </ul>
 *
 * <p>Text is trimmed, because Db2 and Firebird keep names in padded
 * {@code CHAR} columns, and a privilege that is a comma-separated list - H2's
 * {@code RIGHTS}, MySQL's {@code procs_priv} - becomes one row per privilege.
 *
 * <h2>Names and hosts</h2>
 *
 * <p>A MySQL-family account is a user name and a host, {@code 'app'@'%'},
 * and two accounts may share the user name. Where the product's queries are
 * {@link Queries#hosted}, a principal's {@code name} is {@code user@host} -
 * split at the <em>last</em> {@code @}, since a host never holds one and a
 * quoted user name may - and plain {@code user} where the row has no host,
 * which is a MariaDB role. Everywhere else the name is the name.
 *
 * <p>The binds a query names ({@link Query#binds}) are {@code name} (the user
 * part), {@code host} (the host part, empty where there is none) and
 * {@code kind} ({@code USER} or {@code ROLE}, for Db2 and Firebird, which keep
 * a user and a role of one name apart).
 *
 * <p>SQL Server's users and roles are those of the database the session is
 * in: its logins and server roles sit a level above, and a grant on a table is
 * made to a database user. A user's login is one of its properties.
 */
public final class Security {

    /**
     * One catalog query and what its parameter markers are bound to, in order.
     *
     * @param sql   the statement
     * @param binds {@code name}, {@code host} or {@code kind}, one per marker
     */
    public record Query(String sql, List<String> binds) {

        /** @return a query bound as {@code binds} says */
        static Query of(String sql, String... binds) {
            return new Query(sql, List.of(binds));
        }
    }

    /**
     * Where a product reads its principals and their grants from.
     *
     * @param hosted     whether an account is a user and a host
     * @param users      the queries that list users
     * @param roles      the queries that list roles
     * @param privileges the queries that list what one principal holds
     * @param members    the queries that list who holds one role
     */
    public record Queries(boolean hosted, List<Query> users, List<Query> roles,
                          List<Query> privileges, List<Query> members) {
    }

    /** The order levels are listed in: what a principal is, then what it reaches. */
    private static final List<String> LEVELS =
            List.of("role", "system", "database", "schema", "object", "column");

    private Security() {
    }

    // ------------------------------------------------------------ PostgreSQL

    /**
     * Every role {@code pg_roles} lists, which every session may read. A
     * user is a role that can log in, and its attributes are its properties.
     * Source: PostgreSQL documentation, "pg_roles".
     */
    private static final String PG_PRINCIPALS = "SELECT r.rolname, NULL,"
            + " pg_catalog.shobj_description(r.oid, 'pg_authid'),"
            + " r.rolsuper AS superuser, r.rolcreatedb AS create_db,"
            + " r.rolcreaterole AS create_role, r.rolinherit AS inherit,"
            + " r.rolreplication AS replication, r.rolbypassrls AS bypass_rls,"
            + " NULLIF(r.rolconnlimit, -1) AS connection_limit,"
            + " r.rolvaliduntil AS valid_until"
            + " FROM pg_catalog.pg_roles r WHERE %s r.rolcanlogin ORDER BY 1";

    /** The same without what an older server or CockroachDB may lack. */
    private static final String PG_PRINCIPALS_PLAIN = "SELECT rolname, NULL, NULL,"
            + " rolsuper AS superuser FROM pg_catalog.pg_roles WHERE %s rolcanlogin ORDER BY 1";

    /** The grantee's oid, for the {@code aclexplode} queries below. */
    private static final String PG_GRANTEE =
            " (SELECT oid FROM pg_catalog.pg_roles WHERE rolname = ?)";

    /**
     * The roles a role is a member of. {@code pg_auth_members} is readable by
     * everyone, unlike the standard views, which show only the grants the
     * current user can use.
     */
    private static final String PG_MEMBERSHIPS = "SELECT 'role', r.rolname, NULL, NULL,"
            + " NULL, NULL, NULL, g.rolname,"
            + " CASE WHEN m.admin_option THEN 'Y' ELSE 'N' END"
            + " FROM pg_catalog.pg_auth_members m"
            + " JOIN pg_catalog.pg_roles r ON r.oid = m.roleid"
            + " JOIN pg_catalog.pg_roles u ON u.oid = m.member"
            + " LEFT JOIN pg_catalog.pg_roles g ON g.oid = m.grantor"
            + " WHERE u.rolname = ?";

    /**
     * Grants on databases, schemas, relations, columns and routines, from the
     * access lists themselves: {@code aclexplode} reads an entry whoever
     * granted it, which the standard views do not. What an owner holds by
     * owning is not a grant and is left out - an owner's entries appear in the
     * list as soon as anyone else is granted anything.
     * Source: PostgreSQL documentation, "Privileges" and "System Information
     * Functions" ({@code aclexplode}).
     */
    private static final String PG_DATABASE_GRANTS = "SELECT 'database', a.privilege_type,"
            + " d.datname, NULL, 'DATABASE', NULL, NULL,"
            + " pg_catalog.pg_get_userbyid(a.grantor),"
            + " CASE WHEN a.is_grantable THEN 'Y' ELSE 'N' END"
            + " FROM pg_catalog.pg_database d"
            + " CROSS JOIN LATERAL pg_catalog.aclexplode(d.datacl) a"
            + " WHERE d.datname = current_database() AND a.grantee <> d.datdba"
            + " AND a.grantee =" + PG_GRANTEE;

    private static final String PG_SCHEMA_GRANTS = "SELECT 'schema', a.privilege_type,"
            + " current_database(), n.nspname, 'SCHEMA', NULL, NULL,"
            + " pg_catalog.pg_get_userbyid(a.grantor),"
            + " CASE WHEN a.is_grantable THEN 'Y' ELSE 'N' END"
            + " FROM pg_catalog.pg_namespace n"
            + " CROSS JOIN LATERAL pg_catalog.aclexplode(n.nspacl) a"
            + " WHERE a.grantee <> n.nspowner AND a.grantee =" + PG_GRANTEE;

    private static final String PG_RELATION_GRANTS = "SELECT 'object', a.privilege_type,"
            + " current_database(), n.nspname,"
            + " CASE c.relkind WHEN 'v' THEN 'VIEW' WHEN 'm' THEN 'MATERIALIZED VIEW'"
            + " WHEN 'S' THEN 'SEQUENCE' WHEN 'f' THEN 'FOREIGN TABLE' ELSE 'TABLE' END,"
            + " c.relname, NULL, pg_catalog.pg_get_userbyid(a.grantor),"
            + " CASE WHEN a.is_grantable THEN 'Y' ELSE 'N' END"
            + " FROM pg_catalog.pg_class c"
            + " JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace"
            + " CROSS JOIN LATERAL pg_catalog.aclexplode(c.relacl) a"
            + " WHERE a.grantee <> c.relowner AND a.grantee =" + PG_GRANTEE;

    private static final String PG_COLUMN_GRANTS = "SELECT 'column', a.privilege_type,"
            + " current_database(), n.nspname, 'TABLE', c.relname, t.attname,"
            + " pg_catalog.pg_get_userbyid(a.grantor),"
            + " CASE WHEN a.is_grantable THEN 'Y' ELSE 'N' END"
            + " FROM pg_catalog.pg_attribute t"
            + " JOIN pg_catalog.pg_class c ON c.oid = t.attrelid"
            + " JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace"
            + " CROSS JOIN LATERAL pg_catalog.aclexplode(t.attacl) a"
            + " WHERE NOT t.attisdropped AND a.grantee <> c.relowner"
            + " AND a.grantee =" + PG_GRANTEE;

    /** {@code prokind} is PostgreSQL 11's; before it the query is refused. */
    private static final String PG_ROUTINE_GRANTS = "SELECT 'object', a.privilege_type,"
            + " current_database(), n.nspname,"
            + " CASE WHEN p.prokind = 'p' THEN 'PROCEDURE' ELSE 'FUNCTION' END,"
            + " p.proname, NULL, pg_catalog.pg_get_userbyid(a.grantor),"
            + " CASE WHEN a.is_grantable THEN 'Y' ELSE 'N' END"
            + " FROM pg_catalog.pg_proc p"
            + " JOIN pg_catalog.pg_namespace n ON n.oid = p.pronamespace"
            + " CROSS JOIN LATERAL pg_catalog.aclexplode(p.proacl) a"
            + " WHERE a.grantee <> p.proowner AND a.grantee =" + PG_GRANTEE;

    /**
     * The standard views, for a server on PostgreSQL's catalog without
     * {@code aclexplode} - CockroachDB. On PostgreSQL itself they add nothing
     * the queries above did not find. A grant whose grantor is its grantee is
     * what an owner holds.
     */
    private static final String STANDARD_TABLE_GRANTS = "SELECT 'object', privilege_type,"
            + " table_catalog, table_schema, 'TABLE', table_name, NULL, grantor, is_grantable"
            + " FROM information_schema.table_privileges"
            + " WHERE grantee = ? AND (grantor IS NULL OR grantor <> grantee)";

    private static final String STANDARD_ROLE_GRANTS = "SELECT 'role', role_name, NULL,"
            + " NULL, NULL, NULL, NULL, NULL, is_grantable"
            + " FROM information_schema.applicable_roles WHERE grantee = ?";

    private static final String PG_MEMBERS = "SELECT u.rolname, NULL,"
            + " CASE WHEN m.admin_option THEN 'Y' ELSE 'N' END,"
            + " CASE WHEN u.rolcanlogin THEN 'USER' ELSE 'ROLE' END"
            + " FROM pg_catalog.pg_auth_members m"
            + " JOIN pg_catalog.pg_roles r ON r.oid = m.roleid"
            + " JOIN pg_catalog.pg_roles u ON u.oid = m.member"
            + " WHERE r.rolname = ? ORDER BY 1";

    /** PostgreSQL, and CockroachDB on its profile. */
    static final Queries POSTGRESQL = new Queries(false,
            List.of(Query.of(String.format(PG_PRINCIPALS, "")),
                    Query.of(String.format(PG_PRINCIPALS_PLAIN, ""))),
            List.of(Query.of(String.format(PG_PRINCIPALS, "NOT")),
                    Query.of(String.format(PG_PRINCIPALS_PLAIN, "NOT"))),
            List.of(Query.of(PG_MEMBERSHIPS, "name"),
                    Query.of(STANDARD_ROLE_GRANTS, "name"),
                    Query.of(PG_DATABASE_GRANTS, "name"),
                    Query.of(PG_SCHEMA_GRANTS, "name"),
                    Query.of(PG_RELATION_GRANTS, "name"),
                    Query.of(PG_COLUMN_GRANTS, "name"),
                    Query.of(PG_ROUTINE_GRANTS, "name"),
                    Query.of(STANDARD_TABLE_GRANTS, "name")),
            List.of(Query.of(PG_MEMBERS, "name")));

    // ---------------------------------------------------------- MySQL family

    /**
     * The account in {@code 'user'@'host'} form, which is how the
     * {@code information_schema} privilege views name a grantee.
     */
    private static final String MYSQL_GRANTEE = "CONCAT('''', ?, '''@''', ?, '''')";

    /**
     * How {@code CREATE ROLE} leaves an account in {@code mysql.user}: locked,
     * with no password, and that password expired. MySQL keeps a role in the
     * same table as a user, and until it is granted to someone nothing else
     * tells the two apart; a user made with no password, locked and expired
     * on purpose reads as a role too, and can be granted to as one. TiDB makes
     * its roles the same way.
     * Source: MySQL 8.4 Reference Manual, "CREATE ROLE Statement" (a role is
     * "locked, has no password"); checked against MySQL 8.4 and TiDB 8.5.
     */
    private static final String MYSQL_ROLE_SHAPED = "u.account_locked = 'Y'"
            + " AND u.password_expired = 'Y' AND u.authentication_string = ''";

    /**
     * Every account but those granted to someone as a role, which MySQL keeps
     * in the same table, and those shaped as {@code CREATE ROLE} leaves one.
     * Source: MySQL 8.4 Reference Manual, "Grant Tables".
     */
    private static final String MYSQL_USERS = "SELECT u.User, u.Host, NULL,"
            + " u.account_locked AS locked, u.password_expired AS password_expired,"
            + " u.plugin AS auth_plugin, u.password_last_changed AS password_changed,"
            + " NULLIF(u.max_user_connections, 0) AS connection_limit"
            + " FROM mysql.user u WHERE NOT EXISTS (SELECT 1 FROM mysql.role_edges e"
            + " WHERE e.FROM_USER = u.User AND e.FROM_HOST = u.Host)"
            + " AND NOT (" + MYSQL_ROLE_SHAPED + ") ORDER BY 1, 2";

    /** Without what an older server or TiDB may lack. */
    private static final String MYSQL_USERS_PLAIN = "SELECT u.User, u.Host, NULL"
            + " FROM mysql.user u WHERE NOT EXISTS (SELECT 1 FROM mysql.role_edges e"
            + " WHERE e.FROM_USER = u.User AND e.FROM_HOST = u.Host)"
            + " AND NOT (" + MYSQL_ROLE_SHAPED + ") ORDER BY 1, 2";

    /**
     * The account the session is, for a reader who may not see
     * {@code mysql.user}: split at its last {@code @}.
     */
    static final String MYSQL_CURRENT_USER = "SELECT LEFT(CURRENT_USER(),"
            + " CHAR_LENGTH(CURRENT_USER()) - CHAR_LENGTH(SUBSTRING_INDEX(CURRENT_USER(), '@', -1)) - 1),"
            + " SUBSTRING_INDEX(CURRENT_USER(), '@', -1), NULL";

    private static final String MYSQL_ROLES = "SELECT DISTINCT FROM_USER, FROM_HOST, NULL"
            + " FROM mysql.role_edges ORDER BY 1, 2";

    /** The roles nobody holds yet, by their shape. */
    private static final String MYSQL_UNHELD_ROLES = "SELECT u.User, u.Host, NULL"
            + " FROM mysql.user u WHERE " + MYSQL_ROLE_SHAPED + " ORDER BY 1, 2";

    private static final String MYSQL_ROLE_GRANTS = "SELECT 'role',"
            + " CONCAT(FROM_USER, '@', FROM_HOST), NULL, NULL, NULL, NULL, NULL, NULL,"
            + " WITH_ADMIN_OPTION FROM mysql.role_edges WHERE TO_USER = ? AND TO_HOST = ?";

    /**
     * The four standard-shaped privilege views, which a reader without the
     * {@code mysql} schema still sees its own rows of. {@code USAGE} is "no
     * privilege at all", and every account has it.
     * Source: MySQL 8.4 Reference Manual, "INFORMATION_SCHEMA USER_PRIVILEGES".
     */
    private static final String MYSQL_GLOBAL_GRANTS = "SELECT 'system', PRIVILEGE_TYPE,"
            + " NULL, NULL, NULL, NULL, NULL, NULL, IS_GRANTABLE"
            + " FROM information_schema.USER_PRIVILEGES WHERE GRANTEE = " + MYSQL_GRANTEE
            + " AND PRIVILEGE_TYPE <> 'USAGE'";

    private static final String MYSQL_DATABASE_GRANTS = "SELECT 'database', PRIVILEGE_TYPE,"
            + " TABLE_SCHEMA, NULL, 'DATABASE', NULL, NULL, NULL, IS_GRANTABLE"
            + " FROM information_schema.SCHEMA_PRIVILEGES WHERE GRANTEE = " + MYSQL_GRANTEE;

    private static final String MYSQL_TABLE_GRANTS = "SELECT 'object', PRIVILEGE_TYPE,"
            + " TABLE_SCHEMA, NULL, 'TABLE', TABLE_NAME, NULL, NULL, IS_GRANTABLE"
            + " FROM information_schema.TABLE_PRIVILEGES WHERE GRANTEE = " + MYSQL_GRANTEE;

    private static final String MYSQL_COLUMN_GRANTS = "SELECT 'column', PRIVILEGE_TYPE,"
            + " TABLE_SCHEMA, NULL, 'TABLE', TABLE_NAME, COLUMN_NAME, NULL, IS_GRANTABLE"
            + " FROM information_schema.COLUMN_PRIVILEGES WHERE GRANTEE = " + MYSQL_GRANTEE;

    /**
     * Routines have no view: {@code procs_priv} keeps a set of
     * {@code Execute}, {@code Alter Routine} and {@code Grant}, the last of
     * which is the grant option rather than a privilege.
     */
    private static final String MYSQL_ROUTINE_GRANTS = "SELECT 'object',"
            + " UPPER(TRIM(BOTH ',' FROM REPLACE(CONCAT(',', Proc_priv, ','), ',Grant,', ','))),"
            + " Db, NULL, Routine_type, Routine_name, NULL, Grantor,"
            + " CASE WHEN FIND_IN_SET('Grant', Proc_priv) > 0 THEN 'Y' ELSE 'N' END"
            + " FROM mysql.procs_priv WHERE User = ? AND Host = ?";

    private static final String MYSQL_MEMBERS = "SELECT TO_USER, TO_HOST, WITH_ADMIN_OPTION,"
            + " NULL FROM mysql.role_edges WHERE FROM_USER = ? AND FROM_HOST = ? ORDER BY 1, 2";

    private static final List<Query> MYSQL_GRANTS = List.of(
            Query.of(MYSQL_GLOBAL_GRANTS, "name", "host"),
            Query.of(MYSQL_DATABASE_GRANTS, "name", "host"),
            Query.of(MYSQL_TABLE_GRANTS, "name", "host"),
            Query.of(MYSQL_COLUMN_GRANTS, "name", "host"),
            Query.of(MYSQL_ROUTINE_GRANTS, "name", "host"));

    /** MySQL, and TiDB on its profile. */
    static final Queries MYSQL = new Queries(true,
            List.of(Query.of(MYSQL_USERS), Query.of(MYSQL_USERS_PLAIN),
                    Query.of(MYSQL_CURRENT_USER)),
            List.of(Query.of(MYSQL_ROLES), Query.of(MYSQL_UNHELD_ROLES)),
            concat(List.of(Query.of(MYSQL_ROLE_GRANTS, "name", "host")), MYSQL_GRANTS),
            List.of(Query.of(MYSQL_MEMBERS, "name", "host")));

    /**
     * MariaDB marks a role in {@code mysql.user} itself, with an empty host,
     * and keeps who holds it in {@code roles_mapping}: a role granted to a role
     * has an empty host there too.
     * Source: MariaDB documentation, "mysql.user Table" and
     * "mysql.roles_mapping Table".
     */
    private static final String MARIADB_USERS = "SELECT u.User, u.Host, NULL,"
            + " CASE WHEN JSON_VALUE(g.Priv, '$.account_locked') IN ('1', 'true')"
            + " THEN 'Y' ELSE 'N' END AS locked, u.password_expired AS password_expired,"
            + " u.plugin AS auth_plugin, NULLIF(u.max_user_connections, 0) AS connection_limit"
            + " FROM mysql.user u JOIN mysql.global_priv g ON g.User = u.User AND g.Host = u.Host"
            + " WHERE u.is_role = 'N' ORDER BY 1, 2";

    /**
     * Before 10.4, which moved accounts to {@code mysql.global_priv} and made
     * {@code mysql.user} a view over it, there was no lock to read.
     * Source: MariaDB documentation, "mysql.global_priv Table" and "Account
     * Locking".
     */
    private static final String MARIADB_USERS_OLD = "SELECT User, Host, NULL,"
            + " password_expired AS password_expired, plugin AS auth_plugin,"
            + " NULLIF(max_user_connections, 0) AS connection_limit"
            + " FROM mysql.user WHERE is_role = 'N' ORDER BY 1, 2";

    private static final String MARIADB_USERS_PLAIN = "SELECT User, Host, NULL"
            + " FROM mysql.user WHERE is_role = 'N' ORDER BY 1, 2";

    private static final String MARIADB_ROLES = "SELECT User, NULL, NULL FROM mysql.user"
            + " WHERE is_role = 'Y' ORDER BY 1";

    private static final String MARIADB_ROLE_GRANTS = "SELECT 'role', Role, NULL, NULL,"
            + " NULL, NULL, NULL, NULL, Admin_option FROM mysql.roles_mapping"
            + " WHERE User = ? AND Host = ?";

    private static final String MARIADB_MEMBERS = "SELECT User, NULLIF(Host, ''),"
            + " Admin_option, CASE WHEN Host = '' THEN 'ROLE' ELSE 'USER' END"
            + " FROM mysql.roles_mapping WHERE Role = ? ORDER BY 1, 2";

    static final Queries MARIADB = new Queries(true,
            List.of(Query.of(MARIADB_USERS), Query.of(MARIADB_USERS_OLD),
                    Query.of(MARIADB_USERS_PLAIN),
                    Query.of(MYSQL_CURRENT_USER)),
            List.of(Query.of(MARIADB_ROLES)),
            concat(List.of(Query.of(MARIADB_ROLE_GRANTS, "name", "host")), MYSQL_GRANTS),
            List.of(Query.of(MARIADB_MEMBERS, "name")));

    // ---------------------------------------------------------------- Oracle

    /**
     * {@code DBA_USERS} for a reader with the dictionary privilege,
     * {@code ALL_USERS} - which everyone may read - for the rest.
     * {@code ORACLE_MAINTAINED} is 12c's.
     * Source: Oracle Database Reference, "DBA_USERS".
     */
    private static final String ORACLE_USERS = "SELECT USERNAME, NULL, NULL,"
            + " ACCOUNT_STATUS AS account_status, DEFAULT_TABLESPACE AS default_tablespace,"
            + " TEMPORARY_TABLESPACE AS temporary_tablespace, PROFILE AS profile,"
            + " CREATED AS created, EXPIRY_DATE AS expires, LOCK_DATE AS locked_since,"
            + " ORACLE_MAINTAINED AS builtin FROM DBA_USERS ORDER BY 1";

    private static final String ORACLE_USERS_PLAIN = "SELECT USERNAME, NULL, NULL,"
            + " ACCOUNT_STATUS AS account_status, DEFAULT_TABLESPACE AS default_tablespace,"
            + " CREATED AS created FROM DBA_USERS ORDER BY 1";

    private static final String ORACLE_ALL_USERS = "SELECT USERNAME, NULL, NULL,"
            + " CREATED AS created FROM ALL_USERS ORDER BY 1";

    private static final String ORACLE_ROLES = "SELECT ROLE, NULL, NULL,"
            + " AUTHENTICATION_TYPE AS authentication, ORACLE_MAINTAINED AS builtin"
            + " FROM DBA_ROLES ORDER BY 1";

    private static final String ORACLE_ROLES_PLAIN = "SELECT ROLE, NULL, NULL FROM DBA_ROLES"
            + " ORDER BY 1";

    /** Without the dictionary privilege: the roles the session holds. */
    private static final String ORACLE_OWN_ROLES = "SELECT GRANTED_ROLE, NULL, NULL"
            + " FROM USER_ROLE_PRIVS UNION SELECT ROLE, NULL, NULL FROM SESSION_ROLES";

    /**
     * What one grantee holds: the {@code DBA_} view, then the {@code USER_}
     * view, which answers for the session's own user, then the
     * {@code ROLE_} view, which answers for a role the session holds.
     * Source: Oracle Database Reference, "DBA_ROLE_PRIVS", "DBA_SYS_PRIVS",
     * "DBA_TAB_PRIVS", "DBA_COL_PRIVS".
     */
    private static final List<Query> ORACLE_GRANTS = List.of(
            Query.of("SELECT 'role', GRANTED_ROLE, NULL, NULL, NULL, NULL, NULL, NULL,"
                    + " ADMIN_OPTION FROM DBA_ROLE_PRIVS WHERE GRANTEE = ?", "name"),
            Query.of("SELECT 'role', GRANTED_ROLE, NULL, NULL, NULL, NULL, NULL, NULL,"
                    + " ADMIN_OPTION FROM USER_ROLE_PRIVS WHERE USERNAME = ?", "name"),
            Query.of("SELECT 'role', GRANTED_ROLE, NULL, NULL, NULL, NULL, NULL, NULL,"
                    + " ADMIN_OPTION FROM ROLE_ROLE_PRIVS WHERE ROLE = ?", "name"),
            Query.of("SELECT 'system', PRIVILEGE, NULL, NULL, NULL, NULL, NULL, NULL,"
                    + " ADMIN_OPTION FROM DBA_SYS_PRIVS WHERE GRANTEE = ?", "name"),
            Query.of("SELECT 'system', PRIVILEGE, NULL, NULL, NULL, NULL, NULL, NULL,"
                    + " ADMIN_OPTION FROM USER_SYS_PRIVS WHERE USERNAME = ?", "name"),
            Query.of("SELECT 'system', PRIVILEGE, NULL, NULL, NULL, NULL, NULL, NULL,"
                    + " ADMIN_OPTION FROM ROLE_SYS_PRIVS WHERE ROLE = ?", "name"),
            Query.of("SELECT 'object', PRIVILEGE, NULL, OWNER, TYPE, TABLE_NAME, NULL,"
                    + " GRANTOR, GRANTABLE FROM DBA_TAB_PRIVS WHERE GRANTEE = ?", "name"),
            Query.of("SELECT 'object', PRIVILEGE, NULL, OWNER, NULL, TABLE_NAME, NULL,"
                    + " GRANTOR, GRANTABLE FROM DBA_TAB_PRIVS WHERE GRANTEE = ?", "name"),
            Query.of("SELECT 'object', PRIVILEGE, NULL, TABLE_SCHEMA, TYPE, TABLE_NAME, NULL,"
                    + " GRANTOR, GRANTABLE FROM ALL_TAB_PRIVS WHERE GRANTEE = ?", "name"),
            Query.of("SELECT 'object', PRIVILEGE, NULL, OWNER, NULL, TABLE_NAME, NULL, NULL,"
                    + " GRANTABLE FROM ROLE_TAB_PRIVS WHERE ROLE = ? AND COLUMN_NAME IS NULL",
                    "name"),
            Query.of("SELECT 'column', PRIVILEGE, NULL, OWNER, 'TABLE', TABLE_NAME, COLUMN_NAME,"
                    + " GRANTOR, GRANTABLE FROM DBA_COL_PRIVS WHERE GRANTEE = ?", "name"),
            Query.of("SELECT 'column', PRIVILEGE, NULL, TABLE_SCHEMA, 'TABLE', TABLE_NAME,"
                    + " COLUMN_NAME, GRANTOR, GRANTABLE FROM ALL_COL_PRIVS WHERE GRANTEE = ?",
                    "name"),
            Query.of("SELECT 'column', PRIVILEGE, NULL, OWNER, 'TABLE', TABLE_NAME, COLUMN_NAME,"
                    + " NULL, GRANTABLE FROM ROLE_TAB_PRIVS WHERE ROLE = ?"
                    + " AND COLUMN_NAME IS NOT NULL", "name"));

    private static final String ORACLE_MEMBERS = "SELECT p.GRANTEE, NULL, p.ADMIN_OPTION,"
            + " CASE WHEN EXISTS (SELECT 1 FROM DBA_ROLES r WHERE r.ROLE = p.GRANTEE)"
            + " THEN 'ROLE' ELSE 'USER' END FROM DBA_ROLE_PRIVS p"
            + " WHERE p.GRANTED_ROLE = ? ORDER BY 1";

    private static final String ORACLE_OWN_MEMBERSHIP = "SELECT USERNAME, NULL,"
            + " ADMIN_OPTION, 'USER' FROM USER_ROLE_PRIVS WHERE GRANTED_ROLE = ?";

    static final Queries ORACLE = new Queries(false,
            List.of(Query.of(ORACLE_USERS), Query.of(ORACLE_USERS_PLAIN),
                    Query.of(ORACLE_ALL_USERS)),
            List.of(Query.of(ORACLE_ROLES), Query.of(ORACLE_ROLES_PLAIN),
                    Query.of(ORACLE_OWN_ROLES)),
            ORACLE_GRANTS,
            List.of(Query.of(ORACLE_MEMBERS, "name"), Query.of(ORACLE_OWN_MEMBERSHIP, "name")));

    // ------------------------------------------------------------ SQL Server

    /**
     * The database's own principals: users of every kind (SQL, Windows,
     * group, external, certificate- and key-mapped) and roles (database and
     * application). {@code authentication_type_desc} is 2012's.
     * Source: SQL Server documentation, "sys.database_principals".
     */
    private static final String MSSQL_USERS = "SELECT dp.name, NULL, NULL,"
            + " dp.type_desc AS type, sp.name AS login,"
            + " dp.default_schema_name AS default_schema,"
            + " dp.authentication_type_desc AS authentication,"
            + " dp.create_date AS created, dp.modify_date AS modified"
            + " FROM sys.database_principals dp"
            + " LEFT JOIN sys.server_principals sp ON sp.sid = dp.sid"
            + " WHERE dp.type IN ('S', 'U', 'G', 'E', 'X', 'C', 'K') ORDER BY dp.name";

    private static final String MSSQL_USERS_PLAIN = "SELECT name, NULL, NULL,"
            + " type_desc AS type, default_schema_name AS default_schema"
            + " FROM sys.database_principals"
            + " WHERE type IN ('S', 'U', 'G', 'E', 'X', 'C', 'K') ORDER BY name";

    private static final String MSSQL_ROLES = "SELECT name, NULL, NULL, type_desc AS type,"
            + " is_fixed_role AS builtin, create_date AS created"
            + " FROM sys.database_principals WHERE type IN ('R', 'A') ORDER BY name";

    private static final String MSSQL_ROLES_PLAIN = "SELECT name, NULL, NULL,"
            + " type_desc AS type FROM sys.database_principals"
            + " WHERE type IN ('R', 'A') ORDER BY name";

    private static final String MSSQL_ROLE_GRANTS = "SELECT 'role', r.name, NULL, NULL,"
            + " NULL, NULL, NULL, NULL, 'N' FROM sys.database_role_members m"
            + " JOIN sys.database_principals r ON r.principal_id = m.role_principal_id"
            + " JOIN sys.database_principals u ON u.principal_id = m.member_principal_id"
            + " WHERE u.name = ?";

    /**
     * Permissions on the database itself (class 0), which are written without
     * an {@code ON}, and are therefore at level {@code system}; on schemas
     * (class 3); on objects and their columns (class 1). {@code W} is a grant
     * with the grant option and {@code D} a {@code DENY}.
     * Source: SQL Server documentation, "sys.database_permissions".
     */
    private static final String MSSQL_GRANTS = "SELECT"
            + " CASE WHEN p.class = 0 THEN 'system' WHEN p.class = 3 THEN 'schema'"
            + " WHEN p.minor_id = 0 THEN 'object' ELSE 'column' END,"
            + " p.permission_name, DB_NAME(),"
            + " CASE WHEN p.class = 3 THEN SCHEMA_NAME(p.major_id)"
            + " WHEN p.class = 1 THEN OBJECT_SCHEMA_NAME(p.major_id) END,"
            + " CASE WHEN p.class = 3 THEN 'SCHEMA' WHEN p.class = 1 THEN"
            + " (SELECT CASE WHEN o.type IN ('U', 'IT') THEN 'TABLE' WHEN o.type = 'V' THEN 'VIEW'"
            + " WHEN o.type IN ('P', 'PC', 'X') THEN 'PROCEDURE'"
            + " WHEN o.type IN ('FN', 'IF', 'TF', 'FS', 'FT', 'AF') THEN 'FUNCTION'"
            + " WHEN o.type = 'SO' THEN 'SEQUENCE' WHEN o.type = 'SN' THEN 'SYNONYM'"
            + " ELSE o.type_desc END FROM sys.objects o WHERE o.object_id = p.major_id) END,"
            + " CASE WHEN p.class = 1 THEN OBJECT_NAME(p.major_id) END,"
            + " CASE WHEN p.class = 1 AND p.minor_id <> 0"
            + " THEN COL_NAME(p.major_id, p.minor_id) END,"
            + " USER_NAME(p.grantor_principal_id),"
            + " CASE p.state WHEN 'W' THEN 'Y' WHEN 'D' THEN 'DENY' ELSE 'N' END"
            + " FROM sys.database_permissions p"
            + " JOIN sys.database_principals u ON u.principal_id = p.grantee_principal_id"
            + " WHERE u.name = ? AND p.class IN (0, 1, 3)";

    private static final String MSSQL_MEMBERS = "SELECT u.name, NULL, 'N',"
            + " CASE WHEN u.type IN ('R', 'A') THEN 'ROLE' ELSE 'USER' END"
            + " FROM sys.database_role_members m"
            + " JOIN sys.database_principals r ON r.principal_id = m.role_principal_id"
            + " JOIN sys.database_principals u ON u.principal_id = m.member_principal_id"
            + " WHERE r.name = ? ORDER BY 1";

    static final Queries SQLSERVER = new Queries(false,
            List.of(Query.of(MSSQL_USERS), Query.of(MSSQL_USERS_PLAIN)),
            List.of(Query.of(MSSQL_ROLES), Query.of(MSSQL_ROLES_PLAIN)),
            List.of(Query.of(MSSQL_ROLE_GRANTS, "name"), Query.of(MSSQL_GRANTS, "name")),
            List.of(Query.of(MSSQL_MEMBERS, "name")));

    // ------------------------------------------------------------------- Db2

    /**
     * Db2 keeps no users: an authorization id is the operating system's or
     * the directory's, and exists to the database only through what was
     * granted to it. So the users are the user grantees of the authority
     * catalogs - which include every table's owner, who was granted
     * {@code CONTROL} by {@code SYSIBM} when the table was made.
     * Source: Db2 12.1 documentation, "SYSCAT.DBAUTH" and the other
     * {@code SYSCAT.*AUTH} views.
     */
    private static final String DB2_USERS = "SELECT DISTINCT RTRIM(GRANTEE),"
            + " CAST(NULL AS VARCHAR(1)), CAST(NULL AS VARCHAR(1)) FROM ("
            + "SELECT GRANTEE, GRANTEETYPE FROM SYSCAT.DBAUTH"
            + " UNION SELECT GRANTEE, GRANTEETYPE FROM SYSCAT.TABAUTH"
            + " UNION SELECT GRANTEE, GRANTEETYPE FROM SYSCAT.SCHEMAAUTH"
            + " UNION SELECT GRANTEE, GRANTEETYPE FROM SYSCAT.ROLEAUTH"
            + " UNION SELECT GRANTEE, GRANTEETYPE FROM SYSCAT.ROUTINEAUTH) g"
            + " WHERE GRANTEETYPE = 'U' ORDER BY 1";

    private static final String DB2_ROLES = "SELECT RTRIM(ROLENAME),"
            + " CAST(NULL AS VARCHAR(1)), REMARKS, CREATE_TIME AS created"
            + " FROM SYSCAT.ROLES ORDER BY 1";

    /** A grantee of the kind the request names: {@code U} or {@code R}. */
    private static final String DB2_GRANTEE = " RTRIM(a.GRANTEE) = ? AND a.GRANTEETYPE ="
            + " CASE CAST(? AS VARCHAR(4)) WHEN 'ROLE' THEN 'R' ELSE 'U' END";

    /** Database authorities, one column each, written {@code GRANT x ON DATABASE}. */
    private static final String DB2_DATABASE_GRANTS = "SELECT 'database', v.p,"
            + " CAST(NULL AS VARCHAR(1)), CAST(NULL AS VARCHAR(1)), 'DATABASE',"
            + " CAST(NULL AS VARCHAR(1)), CAST(NULL AS VARCHAR(1)), RTRIM(a.GRANTOR), 'N'"
            + " FROM SYSCAT.DBAUTH a, TABLE(VALUES"
            + " ('BINDADD', a.BINDADDAUTH), ('CONNECT', a.CONNECTAUTH),"
            + " ('CREATETAB', a.CREATETABAUTH), ('DBADM', a.DBADMAUTH),"
            + " ('CREATE_EXTERNAL_ROUTINE', a.EXTERNALROUTINEAUTH),"
            + " ('IMPLICIT_SCHEMA', a.IMPLSCHEMAAUTH), ('LOAD', a.LOADAUTH),"
            + " ('CREATE_NOT_FENCED_ROUTINE', a.NOFENCEAUTH),"
            + " ('QUIESCE_CONNECT', a.QUIESCECONNECTAUTH), ('SECADM', a.SECURITYADMAUTH),"
            + " ('SQLADM', a.SQLADMAUTH), ('WLMADM', a.WLMADMAUTH),"
            + " ('EXPLAIN', a.EXPLAINAUTH), ('DATAACCESS', a.DATAACCESSAUTH),"
            + " ('ACCESSCTRL', a.ACCESSCTRLAUTH)) AS v(p, y)"
            + " WHERE v.y = 'Y' AND" + DB2_GRANTEE;

    /**
     * Table privileges: {@code Y} held, {@code G} held with the grant option.
     * What {@code SYSIBM} granted is an owner's, and is left out.
     */
    private static final String DB2_TABLE_GRANTS = "SELECT 'object', v.p,"
            + " CAST(NULL AS VARCHAR(1)), RTRIM(a.TABSCHEMA), 'TABLE', RTRIM(a.TABNAME),"
            + " CAST(NULL AS VARCHAR(1)), RTRIM(a.GRANTOR),"
            + " CASE WHEN v.y = 'G' THEN 'Y' ELSE 'N' END"
            + " FROM SYSCAT.TABAUTH a, TABLE(VALUES"
            + " ('CONTROL', a.CONTROLAUTH), ('ALTER', a.ALTERAUTH), ('DELETE', a.DELETEAUTH),"
            + " ('INDEX', a.INDEXAUTH), ('INSERT', a.INSERTAUTH), ('REFERENCES', a.REFAUTH),"
            + " ('SELECT', a.SELECTAUTH), ('UPDATE', a.UPDATEAUTH)) AS v(p, y)"
            + " WHERE v.y IN ('Y', 'G') AND a.GRANTOR <> 'SYSIBM' AND" + DB2_GRANTEE;

    private static final String DB2_COLUMN_GRANTS = "SELECT 'column',"
            + " CASE a.PRIVTYPE WHEN 'U' THEN 'UPDATE' ELSE 'REFERENCES' END,"
            + " CAST(NULL AS VARCHAR(1)), RTRIM(a.TABSCHEMA), 'TABLE', RTRIM(a.TABNAME),"
            + " RTRIM(a.COLNAME), RTRIM(a.GRANTOR),"
            + " CASE WHEN a.GRANTABLE = 'G' THEN 'Y' ELSE 'N' END"
            + " FROM SYSCAT.COLAUTH a WHERE a.GRANTOR <> 'SYSIBM' AND" + DB2_GRANTEE;

    private static final String DB2_SCHEMA_GRANTS = "SELECT 'schema', v.p,"
            + " CAST(NULL AS VARCHAR(1)), RTRIM(a.SCHEMANAME), 'SCHEMA',"
            + " CAST(NULL AS VARCHAR(1)), CAST(NULL AS VARCHAR(1)), RTRIM(a.GRANTOR),"
            + " CASE WHEN v.y = 'G' THEN 'Y' ELSE 'N' END"
            + " FROM SYSCAT.SCHEMAAUTH a, TABLE(VALUES ('ALTERIN', a.ALTERINAUTH),"
            + " ('CREATEIN', a.CREATEINAUTH), ('DROPIN', a.DROPINAUTH)) AS v(p, y)"
            + " WHERE v.y IN ('Y', 'G') AND a.GRANTOR <> 'SYSIBM' AND" + DB2_GRANTEE;

    private static final String DB2_ROUTINE_GRANTS = "SELECT 'object', 'EXECUTE',"
            + " CAST(NULL AS VARCHAR(1)), RTRIM(a.SCHEMA),"
            + " CASE a.ROUTINETYPE WHEN 'P' THEN 'PROCEDURE' ELSE 'FUNCTION' END,"
            + " RTRIM(r.ROUTINENAME), CAST(NULL AS VARCHAR(1)), RTRIM(a.GRANTOR),"
            + " CASE WHEN a.EXECUTEAUTH = 'G' THEN 'Y' ELSE 'N' END"
            + " FROM SYSCAT.ROUTINEAUTH a JOIN SYSCAT.ROUTINES r"
            + " ON r.ROUTINESCHEMA = a.SCHEMA AND r.SPECIFICNAME = a.SPECIFICNAME"
            + " WHERE a.EXECUTEAUTH IN ('Y', 'G') AND a.GRANTOR <> 'SYSIBM' AND" + DB2_GRANTEE;

    private static final String DB2_SEQUENCE_GRANTS = "SELECT 'object', v.p,"
            + " CAST(NULL AS VARCHAR(1)), RTRIM(a.SEQSCHEMA), 'SEQUENCE', RTRIM(a.SEQNAME),"
            + " CAST(NULL AS VARCHAR(1)), RTRIM(a.GRANTOR),"
            + " CASE WHEN v.y = 'G' THEN 'Y' ELSE 'N' END"
            + " FROM SYSCAT.SEQUENCEAUTH a, TABLE(VALUES ('USAGE', a.USAGEAUTH),"
            + " ('ALTER', a.ALTERAUTH)) AS v(p, y)"
            + " WHERE v.y IN ('Y', 'G') AND a.GRANTOR <> 'SYSIBM' AND" + DB2_GRANTEE;

    private static final String DB2_ROLE_GRANTS = "SELECT 'role', RTRIM(a.ROLENAME),"
            + " CAST(NULL AS VARCHAR(1)), CAST(NULL AS VARCHAR(1)), CAST(NULL AS VARCHAR(1)),"
            + " CAST(NULL AS VARCHAR(1)), CAST(NULL AS VARCHAR(1)), RTRIM(a.GRANTOR), a.ADMIN"
            + " FROM SYSCAT.ROLEAUTH a WHERE" + DB2_GRANTEE;

    private static final String DB2_MEMBERS = "SELECT RTRIM(GRANTEE),"
            + " CAST(NULL AS VARCHAR(1)), ADMIN,"
            + " CASE GRANTEETYPE WHEN 'R' THEN 'ROLE' WHEN 'G' THEN 'GROUP' ELSE 'USER' END"
            + " FROM SYSCAT.ROLEAUTH WHERE ROLENAME = ? ORDER BY 1";

    static final Queries DB2 = new Queries(false,
            List.of(Query.of(DB2_USERS)),
            List.of(Query.of(DB2_ROLES)),
            List.of(Query.of(DB2_ROLE_GRANTS, "name", "kind"),
                    Query.of(DB2_DATABASE_GRANTS, "name", "kind"),
                    Query.of(DB2_SCHEMA_GRANTS, "name", "kind"),
                    Query.of(DB2_TABLE_GRANTS, "name", "kind"),
                    Query.of(DB2_COLUMN_GRANTS, "name", "kind"),
                    Query.of(DB2_ROUTINE_GRANTS, "name", "kind"),
                    Query.of(DB2_SEQUENCE_GRANTS, "name", "kind")),
            List.of(Query.of(DB2_MEMBERS, "name")));

    // -------------------------------------------------------------------- H2

    /**
     * H2 2.x's information schema. A right on a table and one on a schema
     * share {@code RIGHTS}, the second with an empty table name; a role
     * granted shares it too, naming the role. Its {@code RIGHTS} is a list.
     * Source: H2 documentation, "Information Schema".
     */
    static final Queries H2 = new Queries(false,
            List.of(Query.of("SELECT USER_NAME, NULL, REMARKS, IS_ADMIN AS admin"
                    + " FROM INFORMATION_SCHEMA.USERS ORDER BY 1")),
            List.of(Query.of("SELECT ROLE_NAME, NULL, REMARKS FROM INFORMATION_SCHEMA.ROLES"
                    + " ORDER BY 1")),
            List.of(Query.of("SELECT CASE WHEN GRANTEDROLE IS NOT NULL THEN 'role'"
                    + " WHEN COALESCE(TABLE_NAME, '') = '' THEN 'schema' ELSE 'object' END,"
                    + " COALESCE(GRANTEDROLE, RIGHTS), NULL, TABLE_SCHEMA,"
                    + " CASE WHEN GRANTEDROLE IS NOT NULL THEN NULL"
                    + " WHEN COALESCE(TABLE_NAME, '') = '' THEN 'SCHEMA' ELSE 'TABLE' END,"
                    + " NULLIF(TABLE_NAME, ''), NULL, NULL, 'N' FROM INFORMATION_SCHEMA.RIGHTS"
                    + " WHERE GRANTEE = ? AND GRANTEETYPE = ?", "name", "kind")),
            List.of(Query.of("SELECT GRANTEE, NULL, 'N', GRANTEETYPE"
                    + " FROM INFORMATION_SCHEMA.RIGHTS WHERE GRANTEDROLE = ? ORDER BY 1",
                    "name")));

    // --------------------------------------------------------------- reading

    /**
     * Lists the users, or the one the request names.
     *
     * @param conn the live connection
     * @param dbm  the connection metadata, for the product
     * @param req  the request: {@code name}, optional and exact
     * @return the users, sorted by name; empty where the product has none or
     *         the reader may see none
     */
    public static JsonArray users(Connection conn, DatabaseMetaData dbm, JsonObject req) {
        Queries q = queries(dbm);
        return q == null ? new JsonArray() : principals(conn, q, q.users(), req, "users");
    }

    /**
     * Lists the roles, or the one the request names.
     *
     * @param conn the live connection
     * @param dbm  the connection metadata
     * @param req  the request: {@code name}, optional and exact
     * @return the roles, sorted by name
     */
    public static JsonArray roles(Connection conn, DatabaseMetaData dbm, JsonObject req) {
        Queries q = queries(dbm);
        return q == null ? new JsonArray() : principals(conn, q, q.roles(), req, "roles");
    }

    /**
     * Lists what one principal holds.
     *
     * @param conn the live connection
     * @param dbm  the connection metadata
     * @param req  the request: {@code name}, required, and {@code principal},
     *             {@code user} (the default) or {@code role}
     * @return the grants, by level, then object, then privilege
     */
    public static JsonArray privileges(Connection conn, DatabaseMetaData dbm, JsonObject req) {
        Queries q = queries(dbm);
        if (q == null) {
            return new JsonArray();
        }
        String[] who = who(q, req);
        Map<String, JsonObject> found = new LinkedHashMap<>();
        for (Query query : q.privileges()) {
            List<String[]> rows = run(conn, query, who, 9, "privileges");
            for (String[] r : rows) {
                for (String privilege : split(r[1])) {
                    JsonObject o = grant(r, privilege);
                    String key = String.join("\0", nn(o, "level"), privilege, nn(o, "catalog"),
                            nn(o, "schema"), nn(o, "object"), nn(o, "column"));
                    found.putIfAbsent(key, o);
                }
            }
        }
        List<JsonObject> sorted = new ArrayList<>(found.values());
        sorted.sort(Comparator.comparingInt((JsonObject o) -> level(nn(o, "level")))
                .thenComparing(o -> nn(o, "catalog"))
                .thenComparing(o -> nn(o, "schema"))
                .thenComparing(o -> nn(o, "object"))
                .thenComparing(o -> nn(o, "column"))
                .thenComparing(o -> nn(o, "privilege")));
        JsonArray out = new JsonArray();
        sorted.forEach(out::add);
        return out;
    }

    /**
     * Lists who holds one role.
     *
     * @param conn the live connection
     * @param dbm  the connection metadata
     * @param req  the request: {@code name}, required - the role
     * @return the members, by name
     */
    public static JsonArray members(Connection conn, DatabaseMetaData dbm, JsonObject req) {
        Queries q = queries(dbm);
        if (q == null) {
            return new JsonArray();
        }
        String[] who = who(q, req);
        Map<String, JsonObject> found = new LinkedHashMap<>();
        for (Query query : q.members()) {
            for (String[] r : run(conn, query, who, 4, "role members")) {
                if (r[0] == null) {
                    continue;
                }
                JsonObject o = new JsonObject();
                o.addProperty("name", name(q, r[0], r[1]));
                o.addProperty("user", r[0]);
                o.addProperty("host", r[1]);
                o.addProperty("admin", yes(r[2]));
                o.addProperty("kind", r[3] == null ? null : r[3].toUpperCase(Locale.ROOT));
                found.putIfAbsent(nn(o, "name"), o);
            }
        }
        JsonArray out = new JsonArray();
        found.values().stream()
                .sorted(Comparator.comparing((JsonObject o) -> nn(o, "name").toLowerCase(Locale.ROOT)))
                .forEach(out::add);
        return out;
    }

    /** @return the product's queries, or {@code null} where it keeps no principals */
    static Queries queries(DatabaseMetaData dbm) {
        return Dialect.of(dbm).vendor().security();
    }

    /**
     * The principals one list of queries finds: deduplicated by name, the
     * first query's row winning, and sorted by name without regard to case.
     */
    private static JsonArray principals(Connection conn, Queries q, List<Query> list,
                                        JsonObject req, String what) {
        String wanted = blank(Json.str(req, "name"));
        Map<String, JsonObject> found = new LinkedHashMap<>();
        for (Query query : list) {
            Attempt.on(conn, what, c -> {
                try (PreparedStatement ps = c.prepareStatement(query.sql())) {
                    if (!query.binds().isEmpty()) {
                        throw new SQLException("a " + what + " query takes no binds");
                    }
                    try (ResultSet rs = ps.executeQuery()) {
                        ResultSetMetaData md = rs.getMetaData();
                        while (rs.next()) {
                            String user = trim(rs.getString(1));
                            if (user == null) {
                                continue;
                            }
                            String host = md.getColumnCount() >= 2 ? trim(rs.getString(2)) : null;
                            String name = name(q, user, host);
                            if ((wanted != null && !wanted.equals(name)) || found.containsKey(name)) {
                                continue;
                            }
                            JsonObject o = new JsonObject();
                            o.addProperty("name", name);
                            o.addProperty("user", user);
                            o.addProperty("host", host);
                            String remarks = md.getColumnCount() >= 3 ? trim(rs.getString(3)) : null;
                            o.addProperty("remarks", remarks == null || remarks.isEmpty() ? null : remarks);
                            o.add("properties", properties(rs, md));
                            found.put(name, o);
                        }
                    }
                }
                return null;
            }, null);
        }
        JsonArray out = new JsonArray();
        found.values().stream()
                .sorted(Comparator.comparing((JsonObject o) -> nn(o, "name").toLowerCase(Locale.ROOT))
                        .thenComparing(o -> nn(o, "name")))
                .forEach(out::add);
        return out;
    }

    /** Columns 4 on, as {@code [label, value]} pairs in their order. */
    private static JsonArray properties(ResultSet rs, ResultSetMetaData md) throws SQLException {
        JsonArray out = new JsonArray();
        for (int i = 4; i <= md.getColumnCount(); i++) {
            String label = md.getColumnLabel(i);
            if (label == null || label.isEmpty()) {
                continue;
            }
            JsonPrimitive value;
            int type = md.getColumnType(i);
            if (type == Types.BOOLEAN || type == Types.BIT) {
                boolean b = rs.getBoolean(i);
                value = rs.wasNull() ? null : new JsonPrimitive(b);
            } else {
                String s = trim(rs.getString(i));
                value = s == null || s.isEmpty() ? null : new JsonPrimitive(s);
            }
            if (value == null) {
                continue;
            }
            JsonArray pair = new JsonArray();
            pair.add(label.toLowerCase(Locale.ROOT));
            pair.add(value);
            out.add(pair);
        }
        return out;
    }

    /**
     * Runs one query of a principal's, bound as it says, and reads
     * {@code columns} columns of each row as trimmed text. A refused query is
     * no rows.
     */
    private static List<String[]> run(Connection conn, Query query, String[] who, int columns,
                                      String what) {
        return Attempt.on(conn, what, c -> {
            List<String[]> rows = new ArrayList<>();
            try (PreparedStatement ps = c.prepareStatement(query.sql())) {
                for (int i = 0; i < query.binds().size(); i++) {
                    ps.setString(i + 1, bind(query.binds().get(i), who));
                }
                try (ResultSet rs = ps.executeQuery()) {
                    int count = Math.min(columns, rs.getMetaData().getColumnCount());
                    while (rs.next()) {
                        String[] r = new String[columns];
                        for (int i = 0; i < count; i++) {
                            r[i] = trim(rs.getString(i + 1));
                        }
                        rows.add(r);
                    }
                }
            }
            return rows;
        }, List.of());
    }

    /** The value of one bind: {@code who} is user, host and kind. */
    private static String bind(String name, String[] who) {
        return switch (name) {
            case "name" -> who[0];
            case "host" -> who[1];
            case "kind" -> who[2];
            default -> throw new BridgeException("protocol", "unknown security bind: " + name);
        };
    }

    /**
     * The request's principal as user, host and kind. A hosted name is split
     * at its last {@code @}; one with none is a MariaDB role, whose host is
     * empty.
     */
    private static String[] who(Queries q, JsonObject req) {
        String name = Json.str(req, "name");
        if (name == null || name.isEmpty()) {
            throw new BridgeException("protocol", "describe " + Json.str(req, "kind")
                    + " requires 'name'");
        }
        String kind = "role".equalsIgnoreCase(Json.str(req, "principal")) ? "ROLE" : "USER";
        int at = q.hosted() ? name.lastIndexOf('@') : -1;
        if (at < 0) {
            return new String[]{name, "", kind};
        }
        return new String[]{name.substring(0, at), name.substring(at + 1), kind};
    }

    /** A principal's name: {@code user@host} where the product has hosts. */
    private static String name(Queries q, String user, String host) {
        return q.hosted() && host != null ? user + "@" + host : user;
    }

    /** One grant, from a row of nine columns and one of its privileges. */
    private static JsonObject grant(String[] r, String privilege) {
        JsonObject o = new JsonObject();
        o.addProperty("level", r[0] == null ? null : r[0].toLowerCase(Locale.ROOT));
        o.addProperty("privilege", privilege);
        o.addProperty("catalog", r[2]);
        o.addProperty("schema", r[3]);
        o.addProperty("object_type", r[4] == null ? null : r[4].toUpperCase(Locale.ROOT));
        o.addProperty("object", r[5]);
        o.addProperty("column", r[6]);
        o.addProperty("grantor", r[7]);
        String g = r[8] == null ? "" : r[8].toUpperCase(Locale.ROOT);
        boolean denied = g.equals("D") || g.equals("DENY");
        o.addProperty("grantable", !denied && yes(g));
        o.addProperty("denied", denied);
        return o;
    }

    /** Whether a catalog's flag says yes. */
    static boolean yes(String value) {
        if (value == null) {
            return false;
        }
        return switch (value.trim().toUpperCase(Locale.ROOT)) {
            case "Y", "YES", "G", "1", "T", "TRUE" -> true;
            default -> false;
        };
    }

    /** A privilege list - {@code SELECT, INSERT} - as its members. */
    static List<String> split(String privilege) {
        List<String> out = new ArrayList<>();
        if (privilege == null) {
            return out;
        }
        for (String p : privilege.split(",")) {
            String t = p.trim();
            if (!t.isEmpty()) {
                out.add(t);
            }
        }
        return out;
    }

    private static int level(String level) {
        int i = LEVELS.indexOf(level);
        return i < 0 ? LEVELS.size() : i;
    }

    private static String nn(JsonObject o, String key) {
        String s = Json.str(o, key);
        return s == null ? "" : s;
    }

    private static String trim(String s) {
        return s == null ? null : s.trim();
    }

    private static String blank(String s) {
        return s == null || s.isEmpty() ? null : s;
    }

    @SafeVarargs
    private static List<Query> concat(List<Query>... lists) {
        List<Query> out = new ArrayList<>();
        for (List<Query> list : lists) {
            out.addAll(list);
        }
        return List.copyOf(out);
    }
}
