pub const RESTART_COMMANDS_VARIABLE: &str = "METER_RESTART_COMMANDS";

const SLASH: char = '/';
const NAME_ENDS: [char; 2] = [SLASH, ','];

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct RestartCommands {
    commands: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RestartReading {
    pub commands: RestartCommands,
    pub refused: Vec<String>,
}

impl RestartCommands {
    #[must_use]
    pub fn read(text: &str) -> RestartReading {
        let words = text.split_whitespace().map(str::to_owned);
        let (commands, refused) = words.partition(|word: &String| is_slash_command(word));
        RestartReading {
            commands: Self { commands },
            refused,
        }
    }

    #[must_use]
    pub fn as_slice(&self) -> &[String] {
        &self.commands
    }

    #[must_use]
    pub fn first(&self) -> Option<&str> {
        self.commands.first().map(String::as_str)
    }

    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.commands.is_empty()
    }

    #[must_use]
    pub fn names(&self, command: &str) -> bool {
        self.commands.iter().any(|named| named == command)
    }
}

fn is_slash_command(word: &str) -> bool {
    let Some(name) = word.strip_prefix(SLASH) else {
        return false;
    };
    !name.is_empty() && !name.contains(NAME_ENDS)
}

#[cfg(test)]
mod tests {
    use super::*;

    mod given_a_value {
        use super::*;

        #[test]
        fn when_read_then_its_slash_commands_are_named_in_order_and_other_words_refused() {
            let rows: [(&str, &[&str], &[&str]); 8] = [
                ("", &[], &[]),
                (" \t\n", &[], &[]),
                ("/resume-work", &["/resume-work"], &[]),
                (" /b \n\t/a ", &["/b", "/a"], &[]),
                ("resume-work /a", &["/a"], &["resume-work"]),
                ("/ /a a/b", &["/a"], &["/", "a/b"]),
                ("/a,/b", &[], &["/a,/b"]),
                ("/a, /b", &["/b"], &["/a,"]),
            ];

            for (text, named, refused) in rows {
                let reading = RestartCommands::read(text);

                assert_eq!(reading.commands.as_slice(), named, "{text:?}");
                assert_eq!(reading.refused, refused, "{text:?}");
            }
        }
    }
}
