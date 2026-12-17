package comart.rudbman.bridge;

import com.google.gson.JsonArray;
import com.google.gson.JsonElement;
import com.google.gson.JsonObject;
import comart.rudbman.bridge.support.H2;
import org.junit.jupiter.api.AfterEach;
import org.junit.jupiter.api.BeforeEach;
import org.junit.jupiter.api.Test;

import java.util.ArrayList;
import java.util.List;

import static org.junit.jupiter.api.Assertions.assertEquals;
import static org.junit.jupiter.api.Assertions.assertFalse;
import static org.junit.jupiter.api.Assertions.assertTrue;

/**
 * DESCRIBE kinds {@code users}, {@code roles}, {@code privileges} and
 * {@code role_members}, against H2's information schema; and the
 * {@code security} flag of {@code SESSION_INFO}.
 */
class DescribeSecurityTest {

    private long session;

    @BeforeEach
    void setUp() {
        session = H2.open(H2.freshUrl());
        H2.exec(session, "create schema app");
        H2.exec(session, "create table app.person (id int primary key, note varchar(20))");
        H2.exec(session, "create user alice password 'secret'");
        H2.exec(session, "comment on user alice is 'the reader'");
        H2.exec(session, "create role app_rw");
        H2.exec(session, "grant select, insert on app.person to app_rw");
        H2.exec(session, "grant app_rw to alice");
        H2.exec(session, "grant update on app.person to alice");
        H2.exec(session, "grant select on schema app to alice");
    }

    @AfterEach
    void tearDown() {
        H2.close(session);
    }

    private JsonArray items(String... kv) {
        JsonObject req = new JsonObject();
        for (int i = 0; i < kv.length; i += 2) {
            req.addProperty(kv[i], kv[i + 1]);
        }
        return H2.call(Ops.DESCRIBE, session, 0, req).json().get("items").getAsJsonArray();
    }

    private static List<String> names(JsonArray items) {
        List<String> out = new ArrayList<>();
        for (JsonElement e : items) {
            out.add(e.getAsJsonObject().get("name").getAsString());
        }
        return out;
    }

    private static List<String> grants(JsonArray items) {
        List<String> out = new ArrayList<>();
        for (JsonElement e : items) {
            JsonObject o = e.getAsJsonObject();
            StringBuilder s = new StringBuilder(o.get("level").getAsString())
                    .append(' ').append(o.get("privilege").getAsString());
            for (String key : new String[]{"schema", "object"}) {
                if (o.has(key) && !o.get(key).isJsonNull()) {
                    s.append(' ').append(o.get(key).getAsString());
                }
            }
            out.add(s.toString());
        }
        return out;
    }

    @Test
    void theSessionSaysItHasUsersToList() {
        JsonObject info = H2.call(Ops.SESSION_INFO, session, 0, null).json();
        assertTrue(info.get("security").getAsBoolean(), info.toString());
    }

    @Test
    void usersAndRolesAreListedWithTheirComments() {
        JsonArray users = items("kind", "users");
        assertEquals(List.of("ALICE", "SA"), names(users));
        JsonObject alice = users.get(0).getAsJsonObject();
        assertEquals("the reader", alice.get("remarks").getAsString());
        // The admin flag is a property, named by its column label.
        JsonArray admin = alice.get("properties").getAsJsonArray().get(0).getAsJsonArray();
        assertEquals("admin", admin.get(0).getAsString());
        assertFalse(admin.get(1).getAsBoolean());

        assertTrue(names(items("kind", "roles")).contains("APP_RW"));
        assertEquals(List.of("ALICE"), names(items("kind", "users", "name", "ALICE")));
        assertTrue(items("kind", "users", "name", "NOBODY").isEmpty());
    }

    @Test
    void aUsersGrantsComeOneRowPerPrivilegeByLevel() {
        assertEquals(List.of("role APP_RW", "schema SELECT APP", "object UPDATE APP PERSON"),
                grants(items("kind", "privileges", "name", "ALICE")));
        // A role's rights are listed one privilege a row, though H2 keeps them
        // as a list.
        assertEquals(List.of("object INSERT APP PERSON", "object SELECT APP PERSON"),
                grants(items("kind", "privileges", "name", "APP_RW", "principal", "role")));
    }

    @Test
    void aRolesMembersAreListedWithTheirKind() {
        JsonArray members = items("kind", "role_members", "name", "APP_RW");
        assertEquals(List.of("ALICE"), names(members));
        assertEquals("USER", members.get(0).getAsJsonObject().get("kind").getAsString());
    }

    @Test
    void aPrincipalsGrantsNeedItsName() {
        JsonObject req = new JsonObject();
        req.addProperty("kind", "privileges");
        JsonObject err = H2.call(Ops.DESCRIBE, session, 0, req).error();
        assertEquals("protocol", err.get("kind").getAsString(), err.toString());
    }
}
