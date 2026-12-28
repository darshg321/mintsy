// Register files in lookup tables: one write port, two that read at once.
module top(input [31:0] in, output [31:0] out);
    wire clk = in[0], clk2 = in[1], we = in[2], we2 = in[3];
    wire [4:0] ra = in[8:4], rb = in[13:9], wa = in[18:14];
    wire [7:0] d = in[26:19];
    reg [15:0] regs [0:31];
    reg [2:0] little [0:15];
    integer i;
    initial begin for (i = 0; i < 32; i = i + 1) regs[i] = i * 1237; for (i = 0; i < 16; i = i + 1) little[i] = i * 5; end
    always @(posedge clk) if (we) regs[wa] <= {d, d ^ regs[rb][7:0]};
    always @(negedge clk2) if (we2) little[in[30:27]] <= d[2:0];
    wire [15:0] a = ra == 0 ? 0 : regs[ra];
    reg [15:0] held = 0;
    always @(posedge clk) held <= a + regs[rb];
    assign out = {held[15:3], a, little[ra[3:0]]};
endmodule
