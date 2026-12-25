package comart.rudbman.bridge.meta;

import com.google.gson.JsonArray;
import com.google.gson.JsonObject;

import java.sql.Connection;
import java.sql.DatabaseMetaData;
import java.sql.PreparedStatement;
import java.sql.ResultSet;
import java.sql.SQLException;
import java.util.HashMap;
import java.util.HashSet;
import java.util.List;
import java.util.Map;
import java.util.Set;

/**
 * Everything the bridge does differently per database product.
 *
 * <p>Each product the bridge knows is one subclass in this package, and its
 * {@link Dialect} constant holds an instance. The code that reads catalogs,
 * writes DDL and runs jobs asks {@code dialect.vendor()} what to do rather
 * than testing which product it is, so a product's habits are read in one
 * file.
 *
 * <p>Every method's default is what the bridge does for {@link Dialect#OTHER}:
 * the portable, standard-JDBC path. That is safe by the rule every caller
 * already keeps - a product the bridge does not recognize must stay useful -
 * so a new product starts out as {@code OTHER} and overrides only where it
 * differs. Long product-specific SQL and readers stay beside the code that
 * runs them, package-private, and the product's override is what picks them.
 *
 * <p>A product supported from now on is a dialect profile rather than a
 * subclass: {@link ProfileVendor} answers from its {@code bridge} half over a
 * built-in's vendor ({@code docs/dialect-profiles.md}). Changing a built-in:
 * <ol>
 *   <li>Its subclass is where it differs from the portable path. {@link #names}
 *       is the one method every product answers.</li>
 *   <li>A new built-in would also need a {@link Dialect} constant, a place in
 *       its detection order and an id in {@link Dialect#byId}.</li>
 *   <li>Run the container suites against a server of that product.</li>
 * </ol>
 *
 * <p>The constructor is package-private: products live here, beside the
 * package-private readers their overrides call.
 */
public abstract class Vendor {

    Vendor() {
    }

    /** @return whether {@code value} is an integer as a catalog reports one */
    static boolean integer(String value) {
        return value != null && value.matches("-?\\d+");
    }

    /**
     * @param productName {@link DatabaseMetaData#getDatabaseProductName()},
     *                    lower-cased
     * @return whether it names this product
     */
    abstract boolean names(String productName);

    // ------------------------------------------------------------------ names

    /**
     * Whether the JDBC catalog is the namespace a table sits in, the level
     * {@code INFORMATION_SCHEMA} calls a schema.
     *
     * <p>MySQL and MariaDB, which put the database in {@code TABLE_CAT} and
     * leave {@code TABLE_SCHEM} null.
     *
     * @return {@code false} by default
     */
    public boolean catalogIsSchema() {
        return false;
    }

    // --------------------------------------------------------------- catalogs

    /**
     * Whether a result column's catalog, as the driver reports it, is one its
     * own metadata calls recognize. Where it is not, it is dropped rather than
     * passed on to a lookup that can only answer nothing.
     *
     * @return {@code true} by default
     */
    public boolean resultCatalogsResolve() {
        return true;
    }

    /**
     * Whether a session sees only the catalog it connected to, whatever
     * {@code getCatalogs} lists, so that only that one is answered.
     *
     * @return {@code false} by default
     */
    boolean seesOnlyItsCatalog() {
        return false;
    }

    // --------------------------------------------------------------- routines

    /**
     * Whether a procedure's name carries a group number ({@code name;1}) and
     * no separate function list is to be read.
     *
     * @return {@code false} by default
     */
    boolean numbersProcedures() {
        return false;
    }

    /**
     * Tells the overloads of one routine name apart, in place of the driver's
     * list.
     *
     * @param dbm   the connection metadata
     * @param req   the request, for the routine's name and schema
     * @param items the routines the driver listed
     * @return the list to answer, {@code items} unchanged by default
     */
    JsonArray identifyOverloads(DatabaseMetaData dbm, JsonObject req, JsonArray items) {
        return items;
    }

    /**
     * @param remarks a routine's {@code REMARKS} as the driver reported them
     * @return the comment, without anything the driver writes for every
     *         routine; {@code remarks} unchanged by default
     */
    public String routineRemarks(String remarks) {
        return remarks;
    }

    /**
     * Asks the server for a routine's own text.
     *
     * @param conn     the live connection
     * @param id       the quoting rules
     * @param catalog  the routine's catalog, may be {@code null}
     * @param schema   the routine's schema, may be {@code null}
     * @param name     the routine's name
     * @param function whether it is listed as a function
     * @return the text, or {@code null} where the server has none to give;
     *         {@code null} by default
     */
    public String routineText(Connection conn, Ident id, String catalog, String schema,
                              String name, boolean function) {
        return null;
    }

    // -------------------------------------------------------------- sequences

    /**
     * Lists the sequences in a way of the product's own, for a product whose
     * sequences no catalog query of {@link #sequenceQueries} answers.
     *
     * @param conn    the live connection
     * @param id      the quoting rules
     * @param catalog the requested catalog, or {@code null} for any
     * @param schema  the requested schema, or {@code null} for any
     * @param name    the requested sequence, or {@code null} for all
     * @return the sequences, each a row keyed by the column labels a
     *         {@code sequences} query answers with ({@code SEQUENCE_CATALOG},
     *         {@code SEQUENCE_SCHEMA}, {@code SEQUENCE_NAME}, {@code DATA_TYPE},
     *         {@code START_VALUE}, ...), or {@code null} to run
     *         {@link #sequenceQueries}; {@code null} by default
     */
    public List<Map<String, String>> sequences(Connection conn, Ident id, String catalog,
                                               String schema, String name) {
        return null;
    }

    /**
     * @param id      the quoting rules
     * @param catalog the requested catalog, may be {@code null}
     * @return the catalog queries that list sequences, the first one the
     *         server answers being the one used; none by default
     */
    List<String> sequenceQueries(Ident id, String catalog) {
        return List.of();
    }

    // --------------------------------------------------------------- triggers

    /**
     * Lists the triggers in a way of the product's own, for a product with no
     * trigger catalog {@link #triggerQuery} could read.
     *
     * @param conn    the live connection
     * @param catalog the requested catalog, or {@code null} for any
     * @param schema  the requested schema, or {@code null} for any
     * @param name    the requested trigger, or {@code null} for all
     * @return the triggers, each the nine columns of {@link #triggerQuery}'s
     *         rows, or {@code null} to run {@link #triggerQuery}; {@code null}
     *         by default
     */
    public List<String[]> triggers(Connection conn, String catalog, String schema,
                                   String name) {
        return null;
    }

    /**
     * Writes the trigger catalog query, nine columns: catalog, schema, name,
     * table, timing, event, level, enabled, comment.
     *
     * @param sql     the statement, to append to
     * @param args    its bind values, to append to
     * @param id      the quoting rules
     * @param catalog the requested catalog, or {@code null}
     * @param schema  the requested schema, or {@code null}
     * @param name    the requested trigger, or {@code null}
     */
    void triggerQuery(StringBuilder sql, List<String> args, Ident id, String catalog,
                      String schema, String name) {
        sql.append(String.format(Triggers.STANDARD_SQL, "NULL"));
        Triggers.filter(sql, args, "TRIGGER_SCHEMA", schema);
        Triggers.filter(sql, args, "TRIGGER_NAME", name);
        sql.append(" ORDER BY 2, 3");
    }

    /**
     * Rewrites one row of {@link #triggerQuery}'s result, in place, where the
     * product's catalog says something in a shape of its own.
     *
     * @param r the nine columns
     */
    public void triggerRow(String[] r) {
    }

    // --------------------------------------------------------------- security

    /**
     * Where the product's users, roles and grants are read from (see
     * {@link Security}).
     *
     * @return the queries, or {@code null} where the product keeps no users or
     *         roles of its own; {@code null} by default
     */
    public Security.Queries security() {
        return null;
    }

    // --------------------------------------------------------------- comments

    /**
     * Whether {@code getTables} reports a view's type in its {@code REMARKS},
     * where no comment was written.
     *
     * @return {@code false} by default
     */
    boolean marksViewsInRemarks() {
        return false;
    }

    /**
     * Whether the driver leaves out comments the server holds, so that they
     * are read from the catalog.
     *
     * @return {@code false} by default
     */
    boolean hidesComments() {
        return false;
    }

    /**
     * Reads the table comments the driver leaves out.
     *
     * @param conn the live connection
     * @param req  the request's filters, each left out where it is not given:
     *             {@code catalog}, {@code schema} or {@code schema_pattern},
     *             {@code table} or {@code table_pattern}, a pattern being a
     *             {@code LIKE} pattern
     * @return the comments, each row its owner - the catalog where
     *         {@link #catalogIsSchema} holds, the schema otherwise - its table
     *         and its comment; none by default
     * @throws SQLException if the query fails
     */
    public List<String[]> tableComments(Connection conn, Map<String, String> req)
            throws SQLException {
        return List.of();
    }

    /**
     * Reads the column comments the driver leaves out.
     *
     * @param conn the live connection
     * @param req  the request's filters, as {@link #tableComments} takes them,
     *             and {@code column} or {@code column_pattern}
     * @return the comments, each row its owner, its table, its column and its
     *         comment; none by default
     * @throws SQLException if the query fails
     */
    public List<String[]> columnComments(Connection conn, Map<String, String> req)
            throws SQLException {
        return List.of();
    }

    // ----------------------------------------------------------------- upsert

    /**
     * Whether {@link #upsert} can write a statement for this product.
     *
     * @return {@code false} by default: there is no portable upsert
     */
    boolean upserts() {
        return false;
    }

    /**
     * Writes the upsert statement; see {@link Upsert#sql}.
     *
     * @param id        the quoting rules
     * @param qualified the target table, qualified and quoted
     * @param columns   every column written, unquoted, in bind order
     * @param keys      the conflict key columns, unquoted
     * @param updates   the columns that are not part of the key, in order
     * @return SQL with one {@code ?} per column, or {@code null} where
     *         {@link #upserts} is false
     */
    String upsert(Ident id, String qualified, List<String> columns, List<String> keys,
                  List<String> updates) {
        return null;
    }

    // -------------------------------------------------------------- table DDL

    /**
     * @return what a data script runs before its rows, terminated; see
     *         {@link Ddl#dataPrologue}. None by default.
     */
    List<String> dataPrologue() {
        return List.of();
    }

    /** @return what undoes {@link #dataPrologue}, terminated; none by default */
    List<String> dataEpilogue() {
        return List.of();
    }

    /**
     * @return what a DDL script starts with so that its {@code CREATE}s replay
     *         in any order, terminated; see {@link Ddl#scriptPrologue}. None by
     *         default.
     */
    List<String> scriptPrologue() {
        return List.of();
    }

    /** @return what undoes {@link #scriptPrologue}, terminated; none by default */
    List<String> scriptEpilogue() {
        return List.of();
    }

    /**
     * Asks the server for a table's own DDL.
     *
     * @return the text, or {@code null} where the product has none or the
     *         attempt fails; {@code null} by default
     */
    String tableText(Connection conn, Ident id, String catalog, String schema, String table) {
        return null;
    }

    /**
     * The server's own text with the foreign keys out of the creation order's
     * way.
     *
     * @return the script, or {@code null} for a product whose text cannot be
     *         split that way; {@code null} by default
     */
    Ddl.Script nativeSplit(Connection conn, Ident id, String catalog, String schema,
                           String table) {
        return null;
    }

    /**
     * Whether the reconstruction writes a generated column as one: only where
     * {@link #catalogExtras} recovers the expression.
     *
     * @return {@code false} by default
     */
    boolean reconstructsGenerated() {
        return false;
    }

    /**
     * What the product's own catalog knows and JDBC metadata does not: the
     * {@code CHECK} constraints, returned as table-body lines, and what it
     * sets on the columns - native types, generated expressions, identities,
     * default names.
     *
     * @return the table-body lines; none by default, which leaves the
     *         reconstruction what JDBC alone gives
     */
    List<String> catalogExtras(Connection conn, Ident id, String catalog, String schema,
                               String table, List<Ddl.Col> cols) {
        return List.of();
    }

    /**
     * Corrects the driver's {@code IS_GENERATEDCOLUMN}, in place, where it
     * cannot be taken at its word.
     */
    void confirmGenerated(Connection conn, String catalog, String table, List<Ddl.Col> cols) {
    }

    /**
     * @return the names of the table's {@code GENERATED ALWAYS} identity
     *         columns; none by default
     */
    Set<String> alwaysIdentities(Connection conn, String schema, String table) {
        return new HashSet<>();
    }

    /**
     * Whether a statement's object name includes its catalog. Not where a
     * session sees one database and a catalog-qualified name reads as a
     * cross-database reference.
     *
     * @return {@code true} by default
     */
    boolean qualifiesByCatalog() {
        return true;
    }

    /**
     * @param object the table's name, qualified and quoted
     * @return the word written between {@code PRIMARY KEY} and its columns,
     *         such as {@code CLUSTERED}, or {@code null}; {@code null} by default
     */
    String primaryKeyKind(Connection conn, Ident id, String catalog, String object) {
        return null;
    }

    /**
     * Whether a foreign key can be {@code DEFERRABLE}, so that the reconstruction
     * writes what the driver reports of it.
     *
     * @return {@code false} by default
     */
    boolean defersKeys() {
        return false;
    }

    /**
     * Whether comments are part of the {@code CREATE}: a table's as
     * {@code COMMENT=}, a column's as {@code COMMENT} in its definition.
     *
     * @return {@code false} by default
     */
    boolean commentsInline() {
        return false;
    }

    /**
     * Whether comments are written as {@code COMMENT ON} after the
     * {@code CREATE}.
     *
     * @return {@code true} by default
     */
    boolean commentsOn() {
        return true;
    }

    /**
     * The table's indexes as the server writes them, in place of the ones
     * rebuilt from {@code getIndexInfo}.
     *
     * @param qualified the table's name as the {@code CREATE} writes it
     * @return the statements, unterminated, or {@code null} to rebuild them;
     *         {@code null} by default
     */
    List<String> nativeIndexes(Connection conn, Ident id, String catalog, String schema,
                               String table, String qualified) {
        return null;
    }

    /**
     * Which constraint each of a table's indexes enforces, for the structure
     * pane, which drops a unique constraint by the name its index is listed
     * under and drops by {@code DROP INDEX} only the indexes no constraint
     * owns.
     *
     * <p>On most products a constraint's index carries the constraint's name,
     * so that name is the one to drop. But a unique index made by
     * {@code CREATE UNIQUE INDEX} enforces no constraint, and
     * {@code DROP CONSTRAINT} cannot drop it; and H2 gives a constraint's
     * index a name of its own. Where this answers, an index it leaves out
     * enforces nothing, and the pane does not offer it as a constraint but
     * offers it as an index. A product that makes an index for every foreign
     * key (H2, Firebird) answers for those too, under the key's name, since
     * the index cannot be dropped while the key stands; an index a key and a
     * reference share goes by the key.
     *
     * @return constraint names keyed by {@link #indexKey} of the table's
     *         schema and the index, or {@code null} to take every unique
     *         index's name as its constraint's; {@code null} by default, which
     *         is right for a product that drops a unique constraint as the
     *         index it is
     */
    public Map<String, String> indexConstraints(Connection conn, Ident id, String catalog,
                                                String schema, String table) {
        return null;
    }

    /**
     * @param schema the table's schema as {@code getIndexInfo} reports it, or
     *               {@code null} on a product without schemas
     * @return the key {@link #indexConstraints} files {@code index} under
     */
    public static String indexKey(String schema, String index) {
        return (schema == null ? "" : schema.trim()) + '\0' + index.trim();
    }

    /**
     * Runs a dictionary query whose rows are a table's schema, an index and
     * the constraint it enforces, as {@link #indexConstraints} answers.
     *
     * @return the answer, or {@code null} if the query fails
     */
    static Map<String, String> askIndexConstraints(Connection conn, String what, String sql,
                                                   List<String> args) {
        return Attempt.on(conn, what, c -> {
            try (PreparedStatement ps = c.prepareStatement(sql)) {
                for (int i = 0; i < args.size(); i++) {
                    ps.setString(i + 1, args.get(i));
                }
                Map<String, String> out = new HashMap<>();
                try (ResultSet rs = ps.executeQuery()) {
                    while (rs.next()) {
                        String index = rs.getString(2);
                        String constraint = rs.getString(3);
                        if (index != null && constraint != null) {
                            out.put(indexKey(rs.getString(1), index), constraint.trim());
                        }
                    }
                }
                return out;
            }
        }, null);
    }

    /**
     * @return statements, terminated, that set what the product keeps beside
     *         the DDL and comments; none by default
     */
    List<String> extendedProperties(Connection conn, Ident id, String catalog, String schema,
                                    String table) {
        return List.of();
    }

    /**
     * Whether a computed column is written without a type of its own.
     *
     * @return {@code false} by default
     */
    boolean computedHasNoType() {
        return false;
    }

    /**
     * Whether an auto-increment column whose default draws on a sequence is a
     * serial pseudo-type, written as its integer and that default.
     *
     * @return {@code false} by default
     */
    boolean serialColumns() {
        return false;
    }

    /** @return the clause an auto-increment column is written with */
    String identityClause() {
        return "GENERATED BY DEFAULT AS IDENTITY";
    }

    /**
     * Whether a column definition puts {@code NOT NULL} ahead of
     * {@code DEFAULT} and the identity clause, as MySQL's grammar fixes it.
     *
     * @return {@code false} by default: identity or {@code DEFAULT}, then
     *         {@code NOT NULL}
     */
    boolean notNullFirst() {
        return false;
    }

    /**
     * @param name the type's name
     * @param size {@code COLUMN_SIZE}
     * @return the type written with the product's own spelling of an
     *         over-long length, or {@code null}; {@code null} by default
     */
    String maxType(String name, Integer size) {
        return null;
    }

    /**
     * Whether the server makes an index for every foreign key that has none
     * and lists it like any other, so that one backing a foreign key is not
     * written out to be made twice.
     *
     * @return {@code true} by default, the safe answer for an unknown product
     */
    boolean indexesForeignKeys() {
        return true;
    }

    // ------------------------------------------------------------- object DDL

    /** @return a view's own text, or {@code null}; {@code null} by default */
    String viewText(Connection conn, ObjectDdl.Target t) {
        return null;
    }

    /** @return a sequence's own text, or {@code null}; {@code null} by default */
    String sequenceText(Connection conn, ObjectDdl.Target t) {
        return null;
    }

    /** @return a trigger's own text, or {@code null}; {@code null} by default */
    String triggerText(Connection conn, ObjectDdl.Target t) {
        return null;
    }

    /**
     * Whether a {@code CREATE}, and a {@code DROP} other than of a table,
     * names its object without the database, which the product refuses there
     * where a lookup accepts it.
     *
     * @return {@code false} by default
     */
    public boolean createsWithoutCatalog() {
        return false;
    }

    /**
     * Whether {@code CREATE SEQUENCE} takes an {@code AS} type.
     *
     * @return {@code true} by default
     */
    boolean typesSequences() {
        return true;
    }

    /**
     * Whether a sequence cache of one is written {@code NO CACHE}, the product
     * keeping the one as the other and refusing {@code CACHE 1}.
     *
     * @return {@code false} by default
     */
    boolean cacheOfOneIsNoCache() {
        return false;
    }

    // --------------------------------------------------------------- literals

    /**
     * The product's own spelling of one column of the current row, ahead of
     * the general rules; see {@code Literals.literal}.
     *
     * @param rs   the result set, positioned on a row
     * @param i    the column
     * @param type the column's {@link java.sql.Types} code
     * @return the literal, or {@code null} to leave the column to the general
     *         rules; {@code null} by default
     * @throws SQLException if the driver fails
     */
    public String literal(ResultSet rs, int i, int type) throws SQLException {
        return null;
    }

    /**
     * Whether a {@code BIT} column wider than one bit holds a number, written
     * {@code b'1010'}, rather than a truth value.
     *
     * @return {@code false} by default
     */
    public boolean bitsAreNumbers() {
        return false;
    }

    /**
     * Whether a truth value is written {@code 1}/{@code 0}, for a product with
     * no boolean type.
     *
     * @return {@code false} by default: {@code TRUE}/{@code FALSE}
     */
    public boolean booleansAreNumbers() {
        return false;
    }

    /**
     * A character value as a literal.
     *
     * @param s        the value
     * @param national whether the column is one of the national character types
     * @param type     the column's {@link java.sql.Types} code
     * @param rs       the result set, for what else the column says of itself
     * @param i        the column
     * @return the literal; the standard quoted form by default
     * @throws SQLException if the driver fails
     */
    public String stringLiteral(String s, boolean national, int type, ResultSet rs, int i)
            throws SQLException {
        return Ident.literal(s);
    }

    /**
     * @param hex the bytes, as {@link Ident#hex} spells them
     * @return the binary literal; the standard {@code X'…'} by default, which
     *         a product that is not recognized may not take
     */
    public String hexLiteral(String hex) {
        return "X'" + hex + "'";
    }

    // ---------------------------------------------------------------- scripts

    /** Whose command-line client a script is written for. */
    public enum ScriptClient {
        /** Nothing to mark: a body is one token, or the client reads it whole. */
        PLAIN,
        /** {@code mysql}: {@code DELIMITER ;;} around a body. */
        MYSQL,
        /** SQL*Plus and SQLcl: a {@code /} on its own line after PL/SQL. */
        SQLPLUS,
        /** {@code sqlcmd}: {@code GO} around a statement alone in its batch. */
        SQLCMD,
        /** Db2's command line processor: its {@code --#SET TERMINATOR}. */
        CLP,
    }

    /** @return the client a script is written for; {@link ScriptClient#PLAIN} by default */
    public ScriptClient scriptClient() {
        return ScriptClient.PLAIN;
    }

    /**
     * Whether {@code DROP} takes {@code IF EXISTS}.
     *
     * @return {@code false} by default, so that a missing object fails loudly
     */
    public boolean dropsIfExists() {
        return false;
    }

    /**
     * @return what follows a {@code DROP TABLE} to take the foreign keys that
     *         point at it along; nothing by default
     */
    public String dropTableCascade() {
        return "";
    }

    /**
     * Takes one foreign key off a table that may not exist yet, so that the
     * tables can be dropped in any order.
     *
     * @param qualified the table, qualified and quoted
     * @param key       the constraint, quoted
     * @return the statement, terminated, or {@code null} where the product
     *         needs no such step
     */
    public String dropForeignKey(String qualified, String key) {
        return "ALTER TABLE " + qualified + " DROP CONSTRAINT " + key + ";";
    }

    /**
     * Whether an {@code INSERT} takes several rows in one {@code VALUES}.
     *
     * @return {@code true} by default
     */
    public boolean multiRowValues() {
        return true;
    }

    // ----------------------------------------------------------------- backup

    /** A table of a backup plan, as the plan names it. */
    public record Table(String catalog, String schema, String name) {
    }

    /**
     * A sequence of a backup plan: its name, and where the source has it -
     * the value it last handed out, its increment and its start, as the
     * catalog reported them.
     */
    public record Sequence(String catalog, String schema, String name, String value,
                           String increment, String start) {
    }

    /**
     * The statements a table's rows are written between, to let an identity
     * take the source's values and to put it back as it was. {@link #after}
     * is asked once the rows are written.
     */
    public interface RowFence {
        /** Nothing around the rows. */
        RowFence NONE = new RowFence() {
        };

        /** @return the statements before the rows, terminated */
        default List<String> before() {
            return List.of();
        }

        /**
         * @return the statements after the rows, terminated
         * @throws SQLException if the source cannot be read
         */
        default List<String> after() throws SQLException {
            return List.of();
        }
    }

    /**
     * @return the names of the objects an extension owns, which its
     *         {@code CREATE EXTENSION} brings back and the schema's own would
     *         collide with; none by default
     */
    public Set<String> extensionMembers(Connection conn, String schema) {
        return new HashSet<>();
    }

    /**
     * @return the materialized views the driver lists as the tables that hold
     *         their rows, which are written as views; none by default
     */
    public Set<String> materializedViews(Connection conn, String schema) {
        return new HashSet<>();
    }

    /**
     * @return the names the driver lists as tables that are not tables to
     *         write, each coming back with an object of its own; none by
     *         default
     */
    public Set<String> tablesNotWritten(Connection conn, String schema) {
        return new HashSet<>();
    }

    /**
     * What a backup creates ahead of its tables - types, domains,
     * extensions - each with the statement that drops it, or {@code null}.
     *
     * @return the pairs, in creation order; none by default
     */
    public List<String[]> backupPreamble(Connection conn, Ident id, String catalog,
                                         String schema) {
        return List.of();
    }

    /**
     * @param names the sequences the plan writes
     * @return the statements that give those sequences their owning columns
     *         back, terminated; none by default
     */
    public List<String> ownedSequences(Connection conn, Ident id, String schema,
                                       Set<String> names) {
        return List.of();
    }

    /**
     * @return the views a backup writes after the rows, the ones whose own
     *         index the rows would have to keep up; none by default
     */
    public Set<String> indexViews(Connection conn, String schema) {
        return Set.of();
    }

    /**
     * Whether a routine the driver lists under a catalog is a package's,
     * which comes back with its package rather than on its own.
     *
     * @return {@code false} by default
     */
    public boolean packagesRoutines() {
        return false;
    }

    /** @return the packages a backup writes, by name; none by default */
    public List<String> packages(Connection conn, String schema) {
        return List.of();
    }

    /**
     * @param id       the quoting rules
     * @param catalog  the backup's catalog, may be {@code null}
     * @param schema   the backup's schema, may be {@code null}
     * @param routines whether the script creates routines
     * @return what a backup script starts with, after
     *         {@link #scriptPrologue}; nothing by default
     */
    public List<String> backupPrologue(Ident id, String catalog, String schema,
                                       boolean routines) {
        return List.of();
    }

    /**
     * @param id       the quoting rules
     * @param catalog  the backup's catalog, may be {@code null}
     * @param schema   the backup's schema, may be {@code null}
     * @param routines whether the script creates routines
     * @param code     whether it creates views, routines or triggers
     * @return what a backup script ends with, after {@link #scriptEpilogue};
     *         nothing by default
     */
    public List<String> backupEpilogue(Ident id, String catalog, String schema,
                                       boolean routines, boolean code) {
        return List.of();
    }

    /**
     * A table's script with its identity created where the source's
     * continues, for a product whose restored identity would otherwise start
     * over.
     *
     * @return the script; {@code script} unchanged by default
     */
    public Ddl.Script resumeIdentity(Connection conn, Ident id, String catalog, String schema,
                                     String table, Ddl.Script script) {
        return script;
    }

    /**
     * @param listed the sequence's current value as the catalog listed it
     * @return the value a restored sequence has to continue from; {@code listed}
     *         by default
     */
    public String sequenceValue(Connection conn, Ident id, String catalog, String schema,
                                String name, String listed) {
        return listed;
    }

    /**
     * A sequence's {@code CREATE} with its start where the source resumes.
     *
     * @return the text; {@code ddl} unchanged by default
     */
    public String resumeSequence(Connection conn, String schema, String name, String ddl) {
        return ddl;
    }

    /**
     * @param kind {@code function}, {@code procedure}, {@code trigger} or
     *             another object kind
     * @return the {@code sql_mode} the object was created under, which a
     *         restore has to create it under again, or {@code null}; {@code null}
     *         by default
     */
    public String sqlMode(Connection conn, String catalog, String name, String kind) {
        return null;
    }

    /**
     * @return each overload of a routine name's own text, for a product whose
     *         {@code DESCRIBE} answers one; none by default, which keeps the
     *         text it answered
     */
    public List<String> overloadTexts(Connection conn, String schema, String name) {
        return List.of();
    }

    /**
     * @return the statements that drop each overload of a routine name, or
     *         {@code null} for the one plain {@code DROP}; {@code null} by
     *         default
     */
    public List<String> routineDrops(Connection conn, Ident id, String schema, String name,
                                     boolean procedure) {
        return null;
    }

    /**
     * What puts the counters back after the rows: sequences where the source
     * has them, identities and auto-increment marks past the keys handed out.
     *
     * @param sequences the sequences the plan writes
     * @param tables    the tables whose rows it writes
     * @param data      whether it writes rows at all
     * @return the statements, terminated; none by default
     * @throws SQLException if the source cannot be read
     */
    public List<String> counters(DatabaseMetaData dbm, Ident id, List<Sequence> sequences,
                                 List<Table> tables, boolean data) throws SQLException {
        return List.of();
    }

    /**
     * @return the columns whose values come over only as the product's own
     *         text, read with {@link #textColumn}; none by default
     */
    public Set<String> textColumns(Connection conn, String schema, String table) {
        return Set.of();
    }

    /**
     * @param quoted a column of {@link #textColumns}, quoted
     * @return the select-list item that reads it as text under its own name
     */
    public String textColumn(String quoted) {
        return quoted;
    }

    /**
     * @param qualified  the table, qualified and quoted
     * @param identities the auto-increment columns among those written
     * @return what the table's rows are written between; {@link RowFence#NONE}
     *         by default
     * @throws SQLException if the source cannot be read
     */
    public RowFence rowFence(Connection conn, Ident id, String schema, String table,
                             String qualified, List<String> identities) throws SQLException {
        return RowFence.NONE;
    }

    // ------------------------------------------------------------ large reads

    /**
     * How a result larger than the heap is read, which every driver has its
     * own conditions for: one whose conditions are not met reads the result
     * whole, and says nothing.
     *
     * @param fetchSize     what {@link java.sql.Statement#setFetchSize} is given
     * @param inTransaction whether auto-commit has to be off for it
     * @param exclusive     whether the connection has to be left alone until
     *                      the rows are read: no other statement, or no commit
     * @param drains        whether closing the result reads what is left of it
     * @param stop          what stops the query, {@code null} where
     *                      {@link java.sql.Statement#cancel} does at any time
     */
    public record Streaming(int fetchSize, boolean inTransaction, boolean exclusive,
                            boolean drains, ReadStop stop) {
    }

    /**
     * Stops a query whose rows a connection is still sending. Several drivers
     * take {@code Statement.cancel} for a statement being executed and ignore
     * it once {@code executeQuery} has returned.
     */
    @FunctionalInterface
    public interface ReadStop {
        /**
         * Called from any thread, and over again until the read has ended.
         *
         * @param second opens a second connection, as the same user, or hands
         *               out the one it opened before
         * @throws SQLException if the server cannot be told
         */
        void send(Second second) throws SQLException;
    }

    /** A second connection, opened when it is asked for. */
    @FunctionalInterface
    public interface Second {
        /**
         * @return the connection, closed by whoever hands it out
         * @throws SQLException if it cannot be opened
         */
        Connection get() throws SQLException;
    }

    /**
     * @param conn the connection the result will be read from, with none open
     * @param rows the rows to ask for per round trip
     * @return how its driver is made to stream; by default, by the fetch size
     */
    public Streaming streaming(Connection conn, int rows) {
        return new Streaming(rows, false, false, false, null);
    }

    /**
     * Has a second connection understand a query as the first does by now,
     * whatever the user has pointed that one at since it was opened. Asked for
     * a read that is {@linkplain Streaming#exclusive exclusive} and has to be
     * made beside its session.
     *
     * @param session the session's connection
     * @param other   the second one, just opened
     * @throws SQLException if {@code other} cannot be set up
     */
    public void follow(Connection session, Connection other) throws SQLException {
        String catalog = session.getCatalog();
        if (catalog != null && !catalog.equals(other.getCatalog())) {
            other.setCatalog(catalog);
        }
        String schema = session.getSchema();
        if (schema != null && !schema.equals(other.getSchema())) {
            other.setSchema(schema);
        }
    }

    // ---------------------------------------------------------------- extract

    /**
     * Whether a table can carry a {@code GENERATED ALWAYS} identity whose
     * values an {@code INSERT} only takes with {@code OVERRIDING SYSTEM VALUE}.
     *
     * @return {@code false} by default
     */
    public boolean overridesSystemValue() {
        return false;
    }
}
