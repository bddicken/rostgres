#!/usr/bin/perl
#----------------------------------------------------------------------
#
# Generate guc_tables.c from guc_parameters.dat.
#
# Rostgres: with a third argument, also write the same table as Rust
# (guc_tables.inc.rs), which src/backend/utils/misc/guc_tables.rs includes;
# see print_table_rust below.  The C output does not depend on it.
#
# Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
# Portions Copyright (c) 1994, Regents of the University of California
#
# src/backend/utils/misc/gen_guc_tables.pl
#
#----------------------------------------------------------------------

use strict;
use warnings FATAL => 'all';

use FindBin;
use lib "$FindBin::RealBin/../../catalog";
use Catalog;

die "Usage: $0 INPUT_FILE OUTPUT_FILE [RUST_OUTPUT_FILE]\n"
  unless @ARGV == 2 || @ARGV == 3;
my ($input_fname, $output_fname, $rust_output_fname) = @ARGV;

my $parse = Catalog::ParseData($input_fname);

open my $ofh, '>', $output_fname or die;

print_boilerplate($ofh, $output_fname, 'GUC tables');
print_table($ofh);

close $ofh;

if (defined $rust_output_fname)
{
	open my $rfh, '>', $rust_output_fname or die;

	print_boilerplate_rust($rfh, $rust_output_fname, 'GUC tables');
	print_table_rust($rfh);

	close $rfh;
}


# Adds double quotes and escapes as necessary for C strings.
sub dquote
{
	my ($s) = @_;

	return q{"} . $s =~ s/"/\\"/gr . q{"};
}

sub validate_guc_entry
{
	my ($entry) = @_;

	my @required_common =
	  qw(name type context group short_desc variable boot_val);

	my %required_by_type = (
		int => [qw(min max)],
		real => [qw(min max)],
		enum => [qw(options)],
		bool => [],      # no extra required fields
		string => [],    # no extra required fields
	);

	# All fields recognized by the generator.  "line_number" is injected
	# by Catalog::ParseData and is not a user-facing field.
	my %valid_fields = map { $_ => 1 } (
		@required_common,
		qw(long_desc flags ifdef min max options
		  check_hook assign_hook show_hook
		  line_number));

	for my $f (sort keys %$entry)
	{
		unless ($valid_fields{$f})
		{
			die sprintf(
				qq{%s:%d: error: entry "%s" has unrecognized field "%s"\n},
				$input_fname, $entry->{line_number},
				$entry->{name} // '<unknown>', $f);
		}
	}

	for my $f (@required_common)
	{
		unless (defined $entry->{$f})
		{
			die sprintf(
				qq{%s:%d: error: entry "%s" is missing required field "%s"\n},
				$input_fname, $entry->{line_number},
				$entry->{name} // '<unknown>', $f);
		}
	}

	unless (exists $required_by_type{ $entry->{type} })
	{
		die sprintf(
			qq{%s:%d: error: entry "%s" has unrecognized GUC type "%s"\n},
			$input_fname, $entry->{line_number},
			$entry->{name}, $entry->{type} // '<unknown>');
	}

	for my $f (@{ $required_by_type{ $entry->{type} } })
	{
		unless (defined $entry->{$f})
		{
			die sprintf(
				qq{%s:%d: error: entry "%s" of type "%s" is missing required field "%s"\n},
				$input_fname, $entry->{line_number}, $entry->{name},
				$entry->{type}, $f);
		}
	}
}

# Print GUC table.
sub print_table
{
	my ($ofh) = @_;
	my $prev_name = undef;

	print $ofh "\n\n";
	print $ofh "struct config_generic ConfigureNames[] =\n";
	print $ofh "{\n";

	foreach my $entry (@{$parse})
	{
		validate_guc_entry($entry);

		if (defined($prev_name) && lc($prev_name) eq lc($entry->{name}))
		{
			die sprintf(qq{%s:%d: error: duplicate entry "%s"\n},
				$input_fname, $entry->{line_number}, $entry->{name});
		}
		if (defined($prev_name) && lc($prev_name) gt lc($entry->{name}))
		{
			die sprintf(
				qq{%s:%d: error: entries are not in alphabetical order: "%s", "%s"\n},
				$input_fname, $entry->{line_number},
				$prev_name, $entry->{name});
		}

		print $ofh "#ifdef $entry->{ifdef}\n" if $entry->{ifdef};
		print $ofh "\t{\n";
		printf $ofh "\t\t.name = %s,\n", dquote($entry->{name});
		printf $ofh "\t\t.context = %s,\n", $entry->{context};
		printf $ofh "\t\t.group = %s,\n", $entry->{group};
		printf $ofh
		  "\t\t/* translator: GUC parameter \"%s\" short description */\n",
		  $entry->{name};
		printf $ofh "\t\t.short_desc = gettext_noop(%s),\n",
		  dquote($entry->{short_desc});

		if ($entry->{long_desc})
		{
			printf $ofh
			  "\t\t/* translator: GUC parameter \"%s\" long description */\n",
			  $entry->{name};
			printf $ofh "\t\t.long_desc = gettext_noop(%s),\n",
			  dquote($entry->{long_desc});
		}
		printf $ofh "\t\t.flags = %s,\n", $entry->{flags} if $entry->{flags};
		printf $ofh "\t\t.vartype = %s,\n", ('PGC_' . uc($entry->{type}));
		printf $ofh "\t\t._%s = {\n", $entry->{type};
		printf $ofh "\t\t\t.variable = &%s,\n", $entry->{variable};
		printf $ofh "\t\t\t.boot_val = %s,\n", $entry->{boot_val};
		printf $ofh "\t\t\t.min = %s,\n", $entry->{min}
		  if $entry->{type} eq 'int' || $entry->{type} eq 'real';
		printf $ofh "\t\t\t.max = %s,\n", $entry->{max}
		  if $entry->{type} eq 'int' || $entry->{type} eq 'real';
		printf $ofh "\t\t\t.options = %s,\n", $entry->{options}
		  if $entry->{type} eq 'enum';
		printf $ofh "\t\t\t.check_hook = %s,\n", $entry->{check_hook}
		  if $entry->{check_hook};
		printf $ofh "\t\t\t.assign_hook = %s,\n", $entry->{assign_hook}
		  if $entry->{assign_hook};
		printf $ofh "\t\t\t.show_hook = %s,\n", $entry->{show_hook}
		  if $entry->{show_hook};
		print $ofh "\t\t},\n";
		print $ofh "\t},\n";
		print $ofh "#endif\n" if $entry->{ifdef};
		print $ofh "\n";

		$prev_name = $entry->{name};
	}

	print $ofh "\t/* End-of-list marker */\n";
	print $ofh "\t{0}\n";
	print $ofh "};\n";

	return;
}

sub print_boilerplate
{
	my ($fh, $fname, $descr) = @_;
	printf $fh <<EOM, $fname, $descr;
/*-------------------------------------------------------------------------
 *
 * %s
 *    %s
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 * NOTES
 *  ******************************
 *  *** DO NOT EDIT THIS FILE! ***
 *  ******************************
 *
 *  It has been GENERATED by src/backend/utils/misc/gen_guc_tables.pl
 *
 *-------------------------------------------------------------------------
 */
EOM

	return;
}


#----------------------------------------------------------------------
#
# Rostgres: the same table as Rust.
#
# guc_tables.rs includes the output where guc_tables.c includes
# guc_tables.inc.c.  It defines ConfigureNames[] with the C's entries, in
# the C's order, each under the cfg of its #ifdef, and the end-of-list
# marker; it is evaluated at compile time, so the table is a link-time
# constant as the C's is.  Each field the C's designated initializer
# names is written out; the ones it leaves out are zero, as in the C.
#
# The values (boot_val, min, max, flags, options) are C expressions in the
# .dat file.  They are translated token by token: identifiers resolve to
# the bindings and twins of src/pg_sys, or to guc_tables.rs's own items;
# a C cast "(T) e" becomes "(e) as T"; Min() and Max() are expanded as the
# C macros are; the result is converted to the field's type as the C's
# initialization converts it ("as c_int", "as f64", "!= 0" for a bool).
# Arithmetic is done in the Rust types of the operands, which are the C
# types for every name the bindings have (an int macro is i32, a Size
# twin is usize); operands of two different types do not compile, where C
# would convert one, so a new expression of that kind fails the build
# rather than computing something else.  An integer literal takes the type
# of the other operand, as in "SIZE_MAX / (1024 * 1024)", where C computes
# 1024 * 1024 in int: the two agree unless the int arithmetic overflows.
# Likewise bindgen gives an enumerator its enum's type (c_uint) where C
# gives it int; no value here does arithmetic on one.  A C octal literal
# (0700) is written 0o700.
#
# Strings (name, short_desc, long_desc, a string boot_val) are C string
# literal bodies, as dquote() writes them or as the .dat file has them;
# each is decoded to its bytes and written as a Rust C-string literal with
# the same bytes.  gettext_noop(x) is x.
#
#----------------------------------------------------------------------

# A C string literal's body (as dquote() writes it, or as a C literal in
# the .dat file) as the body of a Rust C-string literal with the same bytes.
sub c_body_to_rust
{
	my ($body, $what) = @_;
	my @bytes;

	while (length $body)
	{
		if ($body =~ s/^\\([0-7]{1,3})//)
		{
			push @bytes, oct($1);
		}
		elsif ($body =~ s/^\\x([0-9A-Fa-f]+)//)
		{
			push @bytes, hex($1);
		}
		elsif ($body =~ s/^\\(.)//s)
		{
			my %esc = (
				'n' => 10, 't' => 9, 'r' => 13, 'a' => 7,
				'b' => 8, 'f' => 12, 'v' => 11, '\\' => 92,
				'"' => 34, "'" => 39, '?' => 63);
			die "$input_fname: $what: unknown escape \\$1\n"
			  unless exists $esc{$1};
			push @bytes, $esc{$1};
		}
		else
		{
			$body =~ s/^(.)//s;
			push @bytes, ord($1);
		}
	}

	my $out = '';
	foreach my $b (@bytes)
	{
		die "$input_fname: $what: a NUL byte cannot be in a C string\n"
		  if $b == 0;
		die "$input_fname: $what: not a byte\n" if $b > 255;
		if ($b == 34 || $b == 92)
		{
			$out .= '\\' . chr($b);
		}
		elsif ($b >= 32 && $b < 127)
		{
			$out .= chr($b);
		}
		else
		{
			$out .= sprintf('\\x%02x', $b);
		}
	}
	return $out;
}

# The Rust C-string literal for a Perl string that the C side writes with
# dquote().
sub rust_cstr
{
	my ($s, $what) = @_;

	return 'c"' . c_body_to_rust($s =~ s/"/\\"/gr, $what) . '"';
}

# Split a C expression into tokens.  Comments are returned apart.
sub c_tokens
{
	my ($expr, $what) = @_;
	my @tokens;
	my @comments;

	my $s = $expr;
	while (length $s)
	{
		if ($s =~ s/^\s+//)
		{
			next;
		}
		elsif ($s =~ s{^(/\*.*?\*/)}{}s)
		{
			push @comments, $1;
		}
		elsif ($s =~ s/^(0[xX][0-9A-Fa-f]+)([A-Za-z_]\w*)?//)
		{
			die "$input_fname: $what: number suffix \"$2\" in \"$expr\"\n"
			  if defined $2;
			push @tokens, [ 'num', $1 ];
		}
		elsif ($s =~ s/^((?:\d+\.\d*|\.\d+|\d+)(?:[eE][+-]?\d+)?)([A-Za-z_]\w*)?//)
		{
			die "$input_fname: $what: number suffix \"$2\" in \"$expr\"\n"
			  if defined $2;
			push @tokens, [ 'num', $1 ];
		}
		elsif ($s =~ s/^"((?:[^"\\]|\\.)*)"//s)
		{
			push @tokens, [ 'str', $1 ];
		}
		elsif ($s =~ s/^([A-Za-z_]\w*)//)
		{
			push @tokens, [ 'id', $1 ];
		}
		elsif ($s =~ s/^([()*\/+\-,|])//)
		{
			push @tokens, [ 'op', $1 ];
		}
		else
		{
			die "$input_fname: $what: cannot translate \"$expr\"\n";
		}
	}
	return (\@tokens, \@comments);
}

# Translate a C arithmetic expression (integer or floating point) to Rust.
# Returns the Rust text and whether it is a single primary (which needs no
# parentheses before "as").
sub rust_expr
{
	my ($expr, $what) = @_;
	my ($tokens, $comments) = c_tokens($expr, $what);
	my $pos = 0;

	# The Rust type of a C type name in a cast.
	my %rust_cast_type = (
		'int' => 'core::ffi::c_int',
		'size_t' => 'usize',
		'Size' => 'Size',
		'double' => 'f64',);

	my $peek = sub {
		my ($k) = @_;
		my $t = $tokens->[ $pos + ($k // 0) ];
		return defined $t ? $t : [ 'end', '' ];
	};
	my $expect = sub {
		my ($v) = @_;
		my $t = $peek->();
		die "$input_fname: $what: expected \"$v\" in \"$expr\"\n"
		  unless $t->[0] eq 'op' && $t->[1] eq $v;
		$pos++;
	};

	my ($parse_or, $parse_add, $parse_mul, $parse_unary, $parse_primary);

	# Each returns [text, is_primary].
	$parse_or = sub {
		my $l = $parse_add->();
		while ($peek->()->[0] eq 'op' && $peek->()->[1] eq '|')
		{
			$pos++;
			my $r = $parse_add->();
			$l = [ "$l->[0] | $r->[0]", 0 ];
		}
		return $l;
	};
	$parse_add = sub {
		my $l = $parse_mul->();
		while ($peek->()->[0] eq 'op' && $peek->()->[1] =~ /^[+-]$/)
		{
			my $op = $tokens->[ $pos++ ]->[1];
			my $r = $parse_mul->();
			$l = [ "$l->[0] $op $r->[0]", 0 ];
		}
		return $l;
	};
	$parse_mul = sub {
		my $l = $parse_unary->();
		while ($peek->()->[0] eq 'op' && $peek->()->[1] =~ m{^[*/]$})
		{
			my $op = $tokens->[ $pos++ ]->[1];
			my $r = $parse_unary->();
			$l = [ "$l->[0] $op $r->[0]", 0 ];
		}
		return $l;
	};
	$parse_unary = sub {
		if ($peek->()->[0] eq 'op' && $peek->()->[1] eq '-')
		{
			$pos++;
			my $e = $parse_unary->();
			return [ "-$e->[0]", 0 ];
		}
		return $parse_primary->();
	};
	$parse_primary = sub {
		my $t = $peek->();
		if ($t->[0] eq 'num')
		{
			$pos++;
			my $n = $t->[1];
			# C's octal 0777 is Rust's 0o777; hex is spelled the same
			$n = "0o$1" if $n =~ /^0([0-7]+)$/;
			die "$input_fname: $what: bad octal number \"$n\"\n"
			  if $n =~ /^0\d+$/;
			$n = "0$n" if $n =~ /^\./;
			$n = "${n}0" if $n =~ /\.$/;
			$n =~ s/\.([eE])/.0$1/;
			return [ $n, 1 ];
		}
		if ($t->[0] eq 'op' && $t->[1] eq '(')
		{
			my $n = $peek->(1);
			if (   $n->[0] eq 'id'
				&& exists $rust_cast_type{ $n->[1] }
				&& $peek->(2)->[0] eq 'op'
				&& $peek->(2)->[1] eq ')')
			{
				# a cast: "(T) e" is "(e) as T", as tightly as a C cast
				$pos += 3;
				my $e = $parse_unary->();
				my $inner = $e->[1] ? $e->[0] : "($e->[0])";
				return [ "($inner as $rust_cast_type{$n->[1]})", 1 ];
			}
			$pos++;
			my $e = $parse_or->();
			$expect->(')');
			return [ "($e->[0])", 1 ];
		}
		if ($t->[0] eq 'id')
		{
			$pos++;
			my $name = $t->[1];
			if ($peek->()->[0] eq 'op' && $peek->()->[1] eq '(')
			{
				# c.h: #define Min(x, y) ((x) < (y) ? (x) : (y)), and Max
				die "$input_fname: $what: unknown macro $name in \"$expr\"\n"
				  unless $name eq 'Min' || $name eq 'Max';
				$pos++;
				my $x = $parse_or->();
				$expect->(',');
				my $y = $parse_or->();
				$expect->(')');
				my $cmp = $name eq 'Min' ? '<' : '>';
				my $xp = $x->[1] ? $x->[0] : "($x->[0])";
				my $yp = $y->[1] ? $y->[0] : "($y->[0])";
				return [ "(if $xp $cmp $yp { $x->[0] } else { $y->[0] })", 1 ];
			}
			return [ $name, 1 ];
		}
		die "$input_fname: $what: cannot translate \"$expr\"\n";
	};

	my $result = $parse_or->();
	die "$input_fname: $what: cannot translate \"$expr\"\n"
	  unless $pos == @$tokens;

	my $comment = @$comments ? ' ' . join(' ', @$comments) : '';
	return ($result->[0], $result->[1], $comment);
}

# A value converted to a field's type, as the C's initializer converts it.
sub rust_value
{
	my ($entry, $field) = @_;
	my $expr = $entry->{$field};
	# flags is an int whatever the variable's type
	my $type = $field eq 'flags' ? 'int' : $entry->{type};
	my $what = "entry \"$entry->{name}\" field \"$field\"";

	if ($type eq 'string' && $field eq 'boot_val')
	{
		return 'core::ptr::null()' if $expr eq 'NULL';
		my ($tokens, $comments) = c_tokens($expr, $what);
		my $comment = @$comments ? ' ' . join(' ', @$comments) : '';
		die "$input_fname: $what: cannot translate \"$expr\"\n"
		  unless @$tokens == 1;
		my $t = $tokens->[0];
		return 'c"' . c_body_to_rust($t->[1], $what) . '".as_ptr()' . $comment
		  if $t->[0] eq 'str';
		return "$t->[1].as_ptr()" . $comment if $t->[0] eq 'id';
		die "$input_fname: $what: cannot translate \"$expr\"\n";
	}

	my ($rust, $primary, $comment) = rust_expr($expr, $what);
	my $operand = $primary ? $rust : "($rust)";

	if ($type eq 'bool')
	{
		return $rust . $comment if $rust eq 'true' || $rust eq 'false';
		return "$operand != 0" . $comment;
	}
	return "$operand as f64" . $comment if $type eq 'real';
	return "$operand as core::ffi::c_int" . $comment;
}

# The options pointer: an array of config_enum_entry, or one plus a count
# ("ssl_protocol_versions_info + 1").
sub rust_options
{
	my ($entry) = @_;
	my $what = "entry \"$entry->{name}\" field \"options\"";
	my ($tokens, $comments) = c_tokens($entry->{options}, $what);

	die "$input_fname: $what: cannot translate \"$entry->{options}\"\n"
	  unless @$comments == 0
	  && $tokens->[0]->[0] eq 'id'
	  && (
		@$tokens == 1
		|| (   @$tokens == 3
			&& $tokens->[1]->[0] eq 'op'
			&& $tokens->[1]->[1] eq '+'
			&& $tokens->[2]->[0] eq 'num'
			&& $tokens->[2]->[1] =~ /^\d+$/));

	my $base = "config_enum_options(&raw const $tokens->[0]->[1])";
	return $base if @$tokens == 1;
	return "unsafe { $base.add($tokens->[2]->[1]) }";
}

sub print_table_rust
{
	my ($ofh) = @_;
	my @fixed;
	my @conditional;

	foreach my $entry (@{$parse})
	{
		if ($entry->{ifdef})
		{
			die "$input_fname: entry \"$entry->{name}\": ifdef \"$entry->{ifdef}\" is not one symbol\n"
			  unless $entry->{ifdef} =~ /^\w+$/;
			push @conditional, $entry;
		}
		else
		{
			push @fixed, $entry;
		}
	}

	print $ofh "\n";
	print $ofh
	  "/* The number of entries the #ifdefs give, the end-of-list marker included. */\n";
	print $ofh "const CONFIGURE_NAMES_LEN: usize = " . scalar(@fixed);
	foreach my $entry (@conditional)
	{
		printf $ofh "\n    + cfg!(%s) as usize /* %s */",
		  $entry->{ifdef}, $entry->{name};
	}
	print $ofh "\n    + 1;\n";

	print $ofh "\n";
	print $ofh "#[unsafe(no_mangle)]\n";
	print $ofh
	  "#[allow(unused_parens, clippy::unnecessary_cast, clippy::identity_op)]\n";
	print $ofh
	  "pub static mut ConfigureNames: [config_generic; CONFIGURE_NAMES_LEN] = {\n";
	print $ofh "    /* every byte zero, as the C's static storage is */\n";
	print $ofh
	  "    let mut configure_names: [config_generic; CONFIGURE_NAMES_LEN] =\n";
	print $ofh "        unsafe { core::mem::zeroed() };\n";
	print $ofh "    let mut n: usize = 0;\n";

	foreach my $entry (@{$parse})
	{
		my $type = $entry->{type};
		my $in = $entry->{ifdef} ? '        ' : '    ';

		print $ofh "\n";
		if ($entry->{ifdef})
		{
			print $ofh "    #[cfg($entry->{ifdef})]\n";
			print $ofh "    {\n";
		}
		print $ofh "${in}configure_names[n] = config_generic {\n";
		printf $ofh "${in}    name: %s.as_ptr(),\n",
		  rust_cstr($entry->{name}, "entry \"$entry->{name}\" name");
		printf $ofh "${in}    context: %s,\n", $entry->{context};
		printf $ofh "${in}    group: %s,\n", $entry->{group};
		printf $ofh
		  "${in}    /* translator: GUC parameter \"%s\" short description */\n",
		  $entry->{name};
		printf $ofh "${in}    short_desc: %s.as_ptr(), /* gettext_noop */\n",
		  rust_cstr($entry->{short_desc}, "entry \"$entry->{name}\" short_desc");

		if ($entry->{long_desc})
		{
			printf $ofh
			  "${in}    /* translator: GUC parameter \"%s\" long description */\n",
			  $entry->{name};
			printf $ofh "${in}    long_desc: %s.as_ptr(), /* gettext_noop */\n",
			  rust_cstr($entry->{long_desc},
				"entry \"$entry->{name}\" long_desc");
		}
		printf $ofh "${in}    flags: %s,\n", rust_value($entry, 'flags')
		  if $entry->{flags};
		printf $ofh "${in}    vartype: %s,\n", ('PGC_' . uc($type));
		print $ofh "${in}    __bindgen_anon_1: config_generic__bindgen_ty_1 {\n";
		printf $ofh "${in}        _%s: config_%s {\n", $type, $type;
		die "$input_fname: entry \"$entry->{name}\": variable \"$entry->{variable}\" is not a name\n"
		  unless $entry->{variable} =~ /^[A-Za-z_]\w*$/;
		printf $ofh "${in}            variable: &raw mut %s,\n",
		  $entry->{variable};
		printf $ofh "${in}            boot_val: %s,\n",
		  rust_value($entry, 'boot_val');
		printf $ofh "${in}            min: %s,\n", rust_value($entry, 'min')
		  if $type eq 'int' || $type eq 'real';
		printf $ofh "${in}            max: %s,\n", rust_value($entry, 'max')
		  if $type eq 'int' || $type eq 'real';
		printf $ofh "${in}            options: %s,\n", rust_options($entry)
		  if $type eq 'enum';

		foreach my $hook (qw(check_hook assign_hook show_hook))
		{
			next unless $entry->{$hook};
			die "$input_fname: entry \"$entry->{name}\": $hook \"$entry->{$hook}\" is not a name\n"
			  unless $entry->{$hook} =~ /^[A-Za-z_]\w*$/;
			printf $ofh "${in}            %s: Some(%s),\n", $hook,
			  $entry->{$hook};
		}
		print $ofh "${in}            ..unsafe { core::mem::zeroed() }\n";
		print $ofh "${in}        },\n";
		print $ofh "${in}    },\n";
		print $ofh "${in}    ..unsafe { core::mem::zeroed() }\n";
		print $ofh "${in}};\n";
		print $ofh "${in}n += 1;\n";
		print $ofh "    }\n" if $entry->{ifdef};
	}

	print $ofh "\n";
	print $ofh "    /* End-of-list marker */\n";
	print $ofh "    /* {0}: configure_names[n] is zero already */\n";
	print $ofh "    n += 1;\n";
	print $ofh "    assert!(n == CONFIGURE_NAMES_LEN);\n";
	print $ofh "    configure_names\n";
	print $ofh "};\n";

	return;
}

sub print_boilerplate_rust
{
	my ($fh, $fname, $descr) = @_;
	printf $fh <<EOM, $fname, $descr;
/*-------------------------------------------------------------------------
 *
 * %s
 *    %s
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 * NOTES
 *  ******************************
 *  *** DO NOT EDIT THIS FILE! ***
 *  ******************************
 *
 *  It has been GENERATED by src/backend/utils/misc/gen_guc_tables.pl
 *  for src/backend/utils/misc/guc_tables.rs, which includes it.
 *
 *-------------------------------------------------------------------------
 */
EOM

	return;
}
