//! Distribute reads of a private aggregate over the incoming edges of a join.
//! Each component already exists as a typed SSA value at its source. The
//! projection's own destination becomes the new parameter, so neither field
//! evaluation nor a managed allocation moves through the branch.
use super::{Point, Source, removable};
use crate::{
    function::MirFunction,
    ids::TempId,
    instruction::{Instruction, MirValue},
    passes::{Work, dead::BlockEdit},
    verify::MirVerificationError,
};
use std::collections::{BTreeMap, BTreeSet, HashMap};

#[derive(Default)]
pub(super) struct Inputs {
    reads: HashMap<(usize, TempId), Vec<Point>>,
    edges: BTreeMap<usize, Vec<Edge>>,
}

struct Edge {
    predecessor: usize,
    ordinal: usize,
    constructor: TempId,
}

pub(super) struct Split {
    target: usize,
    slot: usize,
    sources: Vec<Point>,
    columns: Vec<Column>,
}

struct Column {
    read: Point,
    parameter: MirValue,
    incoming: Vec<(usize, usize, MirValue)>,
    repeats: Vec<(Point, MirValue)>,
}

impl Inputs {
    pub(super) fn has_candidates(&self) -> bool {
        !self.reads.is_empty() && !self.edges.is_empty()
    }

    pub(super) fn project(&mut self, target: usize, base: TempId, point: Point) {
        self.reads.entry((target, base)).or_default().push(point);
    }

    pub(super) fn edge(
        &mut self,
        predecessor: usize,
        ordinal: usize,
        target: usize,
        constructor: TempId,
    ) {
        self.edges.entry(target).or_default().push(Edge {
            predecessor,
            ordinal,
            constructor,
        });
    }

    pub(super) fn resolve(
        self,
        function: &MirFunction,
        constructors: &HashMap<TempId, Source<'_>>,
        indices: &HashMap<TempId, usize>,
        incoming: &[usize],
        uses: &[usize],
        work: &mut Work<'_>,
    ) -> Result<Vec<Split>, MirVerificationError> {
        let mut splits = Vec::new();
        for (target, edges) in self.edges {
            work.charge(1)?;
            if edges.len() != incoming[target] {
                continue;
            }
            'params: for (slot, parameter) in function.blocks[target].parameters.iter().enumerate()
            {
                work.charge(1)?;
                let Some(reads) = self.reads.get(&(target, parameter.temp)) else {
                    continue;
                };
                if uses[parameter.temp.index()] != reads.len() {
                    continue;
                }
                let mut sources = Vec::new();
                for edge in &edges {
                    work.charge(1)?;
                    let argument =
                        function.blocks[edge.predecessor].edge_arguments[edge.ordinal][slot];
                    if argument.temp != edge.constructor || uses[argument.temp.index()] != 1 {
                        continue 'params;
                    }
                    let source = &constructors[&argument.temp];
                    if !removable(function, source.origin) {
                        continue 'params;
                    }
                    sources.push(source.origin);
                }
                // Multiple uses of one field need only one parameter. Check
                // the actual projection on the first source before reusing
                // a column, including the applied owner and variant.
                let mut positions = HashMap::<usize, usize>::new();
                let mut columns = Vec::<Column>::new();
                for &(block, pos) in reads {
                    work.charge(1)?;
                    if !removable(function, (block, pos)) {
                        continue 'params;
                    }
                    let op = &function.blocks[block].instructions[pos];
                    let field = match op {
                        Instruction::ReadAggregateField { field, .. } => field.slot,
                        Instruction::ReadAggregateIndex { index, .. } => {
                            let Some(&slot) = indices.get(&index.temp) else {
                                continue 'params;
                            };
                            slot
                        }
                        Instruction::ReadEnumPayload { index, .. } => *index,
                        _ => continue 'params,
                    };
                    let parameter = op.output().expect("projection");
                    let mut incoming = Vec::new();
                    for edge in &edges {
                        work.charge(1)?;
                        let source = &constructors[&edge.constructor];
                        let Some(Instruction::Move { src, .. }) =
                            source.value.project(op, &function.semantic, indices)
                        else {
                            continue 'params;
                        };
                        if let Some(&column) = positions.get(&field) {
                            columns[column].repeats.push(((block, pos), parameter));
                            break;
                        }
                        incoming.push((edge.predecessor, edge.ordinal, src));
                    }
                    if !incoming.is_empty() {
                        positions.insert(field, columns.len());
                        columns.push(Column {
                            read: (block, pos),
                            parameter,
                            incoming,
                            repeats: Vec::new(),
                        });
                    }
                }
                splits.push(Split {
                    target,
                    slot,
                    sources,
                    columns,
                });
            }
        }
        Ok(splits)
    }
}

pub(super) fn commit(
    function: &mut MirFunction,
    splits: Vec<Split>,
    remove: &mut BTreeSet<Point>,
    work: &mut Work<'_>,
) -> Result<Vec<BlockEdit>, MirVerificationError> {
    work.charge(function.blocks.len())?;
    let mut edits: Vec<_> = function
        .blocks
        .iter()
        .map(|_| BlockEdit::Keep {
            dead_parameters: Vec::new(),
        })
        .collect();
    for split in splits {
        work.charge(1 + split.sources.len())?;
        let BlockEdit::Keep { dead_parameters } = &mut edits[split.target] else {
            unreachable!()
        };
        dead_parameters.push(split.slot);
        remove.extend(split.sources);
        for column in split.columns {
            work.charge(1)?;
            remove.insert(column.read);
            function.blocks[split.target]
                .parameters
                .push(column.parameter);
            for ((block, pos), dst) in column.repeats {
                work.charge(1)?;
                function.blocks[block].instructions[pos] = Instruction::Move {
                    dst,
                    src: column.parameter,
                };
            }
            for (pred, ordinal, argument) in column.incoming {
                work.charge(1)?;
                function.blocks[pred].edge_arguments[ordinal].push(argument);
            }
        }
    }
    Ok(edits)
}
